//! What `#[rpc::service]` generates against (ADR 0014 D11, design note §1 and §4).
//!
//! The attribute ([`crate::service`](macro@crate::service)) turns a trait of procedures into a
//! service. For `trait Greeter` it emits the trait itself (the **handler trait**: every method
//! returns an `Effect<A, E, DynEnv>`), and next to it
//!
//! - `GreeterService`, an [`RpcService`] with the service's name, version and
//!   [`contract`](RpcService::contract), plus `register` / `group` / `server` / `mount`, which
//!   put an implementation of the trait in an [`RpcGroup`], an [`RpcServer`](crate::RpcServer)
//!   or a typed router;
//! - `GreeterClient<T>`, the Rust client, generic over the [`RpcTransport`] it calls through:
//!   [`LocalTransport`] (in-process, every kind) or [`HttpTransport`] (feature `client`;
//!   queries and mutations over `POST /rpc`). Each method returns an effect whose error is a
//!   [`RpcCallError`] of the procedure's typed error.
//!
//! `#[derive(RpcErrorUnion)]` ([`crate::RpcErrorUnion`](macro@crate::RpcErrorUnion)) makes an
//! enum a typed error union: it implements [`RpcErrorStatus`](crate::RpcErrorStatus),
//! [`RpcErrorUnion`](trait@crate::error_union::RpcErrorUnion) and [`RpcErrorDecode`], and refuses the reserved tags of design note §4.
//!
//! Inputs, outputs, stream items and error fields cross the wire through [`types`]: `String`,
//! `bool`, `i64`, `f64`, `()`, `Option<T>` and `Vec<T>` are built in, and any other type must
//! implement [`RpcSchema`] — which every `#[derive(id_effect::Schema)]` struct does.
//!
//! ```rust
//! use id_effect::{DynEnv, Effect, Never, fail, succeed};
//! use id_effect_rpc_server::service::{LocalTransport, RpcCallError, RpcService};
//! use id_effect_rpc_server as rpc;
//!
//! #[derive(Debug, rpc::RpcErrorUnion)]
//! enum GreetError {
//!   #[rpc(status = 404)]
//!   Unknown { name: String },
//! }
//!
//! /// Says hello.
//! #[rpc::service(version = 1)]
//! trait Greeter {
//!   /// Greets someone.
//!   #[query]
//!   #[public]
//!   fn greet(&self, name: String) -> Effect<String, GreetError, DynEnv>;
//! }
//!
//! struct Hello;
//!
//! impl Greeter for Hello {
//!   fn greet(&self, name: String) -> Effect<String, GreetError, DynEnv> {
//!     if name.is_empty() {
//!       fail(GreetError::Unknown { name })
//!     } else {
//!       succeed(format!("Hello, {name}!"))
//!     }
//!   }
//! }
//!
//! let contract = GreeterService::contract();
//! assert_eq!((contract.name.as_str(), contract.version), ("Greeter", 1));
//! assert_eq!(contract.procedures[0].description.as_deref(), Some("Greets someone."));
//!
//! let client = GreeterService::client(LocalTransport::new(GreeterService::group(Hello), DynEnv::new()));
//! # let rt = tokio::runtime::Runtime::new().unwrap();
//! # rt.block_on(async {
//! let hello = id_effect_axum::run_with_env(id_effect::HNil, move |_| client.greet("Ada".into()));
//! assert_eq!(hello.await.into_result().ok().as_deref(), Some("Hello, Ada!"));
//! # });
//! ```

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use futures_util::future::{Either, select};
use http::HeaderMap;
use http::request::Parts;
use id_effect::DynEnv;

pub use id_effect_rpc_client::service::*;

use crate::cancel::CallControl;
use crate::handler::CallContext;
use crate::registry::RpcGroup;
use crate::server::dispatch::{self, Rejection};
use crate::wire::{CallId, Cursor, Frame, INITIAL_CREDITS, WireExit};

// ---------------------------------------------------------------------------------------------
// The in-process transport
// ---------------------------------------------------------------------------------------------

/// Calls the procedures of a group in the same process, through the same dispatch as the
/// network transports: version lookup, guards (against [`LocalTransport::with_headers`]),
/// decoding, error mapping and cancellation. Every kind is carried.
#[derive(Clone)]
pub struct LocalTransport {
  group: Arc<RpcGroup>,
  env: DynEnv,
  headers: HeaderMap,
  next_id: Arc<AtomicU64>,
}

impl std::fmt::Debug for LocalTransport {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("LocalTransport")
      .field("procedures", &self.group.len())
      .finish_non_exhaustive()
  }
}

impl LocalTransport {
  /// Call `group`'s procedures with `env`.
  pub fn new(group: RpcGroup, env: DynEnv) -> Self {
    Self {
      group: Arc::new(group),
      env,
      headers: HeaderMap::new(),
      next_id: Arc::new(AtomicU64::new(1)),
    }
  }

  /// Present `headers` to the procedures' guards.
  #[must_use]
  pub fn with_headers(mut self, headers: HeaderMap) -> Self {
    self.headers = headers;
    self
  }

  fn parts(&self) -> Parts {
    let mut parts = http::Request::new(()).into_parts().0;
    parts.headers = self.headers.clone();
    parts
  }

  fn next(&self) -> u64 {
    self.next_id.fetch_add(1, Ordering::Relaxed)
  }

  fn ctx(&self) -> CallContext {
    CallContext::new(self.env.clone(), format!("local-{}", self.next()))
  }

  fn call_id(&self) -> CallId {
    CallId::new(self.next()).unwrap_or(CallId::CONNECTION)
  }
}

fn rejection(rejection: Rejection) -> TransportError {
  let status = match rejection {
    Rejection::UnknownProcedure { .. } => 404,
    Rejection::Refused(response) => response.status().as_u16(),
    Rejection::WrongKind { .. } => 400,
  };
  TransportError::Refused {
    status,
    problem: None,
  }
}

/// Frames that also drive the forwarding of the client's items (two-way streams).
struct Forwarding {
  frames: FrameStream,
  forward: Option<BoxFuture<()>>,
}

impl futures_util::Stream for Forwarding {
  type Item = Frame;

  fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Frame>> {
    let this = self.get_mut();
    if let Some(forward) = this.forward.as_mut()
      && forward.as_mut().poll(cx).is_ready()
    {
      this.forward = None;
    }
    this.frames.as_mut().poll_next(cx)
  }
}

fn forward(mut items: ItemReceiver, tx: crate::handler::InboundSender) -> BoxFuture<()> {
  Box::pin(async move {
    while let Some(item) = items.recv().await {
      if !tx.send(item).await {
        break;
      }
    }
  })
}

const WINDOW: usize = INITIAL_CREDITS as usize;

impl RpcTransport for LocalTransport {
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let parts = this.parts();
      let entry = dispatch::open(&this.group, &parts, &call.tag, Some(call.version))
        .await
        .map_err(rejection)?;
      let run = dispatch::start_unary(entry, call.payload, this.ctx(), CallControl::none())
        .map_err(rejection)?;
      Ok(run.await.exit)
    })
  }

  fn server_stream(&self, call: TransportCall) -> BoxFuture<Result<FrameStream, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let parts = this.parts();
      let entry = dispatch::open(&this.group, &parts, &call.tag, Some(call.version))
        .await
        .map_err(rejection)?;
      let frames = dispatch::start_server_stream(
        entry,
        this.call_id(),
        call.payload,
        this.ctx(),
        CallControl::none(),
        WINDOW,
      )
      .map_err(rejection)?;
      Ok(Box::pin(frames) as FrameStream)
    })
  }

  fn client_stream(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<WireExit, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let parts = this.parts();
      let entry = dispatch::open(&this.group, &parts, &call.tag, Some(call.version))
        .await
        .map_err(rejection)?;
      let (tx, run) = dispatch::start_client_stream(entry, this.ctx(), CallControl::none(), WINDOW)
        .map_err(rejection)?;
      let outcome = match select(run, forward(items, tx)).await {
        Either::Left((outcome, _)) => outcome,
        Either::Right(((), run)) => run.await,
      };
      Ok(outcome.exit)
    })
  }

  fn bidi(
    &self,
    call: TransportCall,
    items: ItemReceiver,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let parts = this.parts();
      let entry = dispatch::open(&this.group, &parts, &call.tag, Some(call.version))
        .await
        .map_err(rejection)?;
      let (tx, frames) = dispatch::start_bidi(
        entry,
        this.call_id(),
        this.ctx(),
        CallControl::none(),
        WINDOW,
      )
      .map_err(rejection)?;
      Ok(Box::pin(Forwarding {
        frames: Box::pin(frames),
        forward: Some(forward(items, tx)),
      }) as FrameStream)
    })
  }

  fn subscribe(
    &self,
    call: TransportCall,
    after: Option<Cursor>,
  ) -> BoxFuture<Result<FrameStream, TransportError>> {
    let this = self.clone();
    Box::pin(async move {
      let parts = this.parts();
      let entry = dispatch::open(&this.group, &parts, &call.tag, Some(call.version))
        .await
        .map_err(rejection)?;
      let frames = dispatch::start_subscription(
        entry,
        this.call_id(),
        call.payload,
        after,
        this.ctx(),
        CallControl::none(),
        WINDOW,
      )
      .map_err(rejection)?;
      Ok(Box::pin(frames) as FrameStream)
    })
  }
}

// ---------------------------------------------------------------------------------------------
// Macro support
// ---------------------------------------------------------------------------------------------

/// Paths the macros expand to. Not a public API.
#[doc(hidden)]
pub mod __private {
  pub use id_effect_axum::route::Router;
  pub use id_effect_rpc_client::service::__private::*;

  /// The policy name of a guard (the contract's `access.guarded.policies`).
  pub fn guard_policy<G: id_effect_axum::route::RouteGuard>(guard: &G) -> String {
    guard.policy().to_owned()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn local_transports_debug_their_procedures() {
    let local = LocalTransport::new(RpcGroup::new(), DynEnv::new());
    assert!(format!("{local:?}").contains("procedures"));
  }
}
