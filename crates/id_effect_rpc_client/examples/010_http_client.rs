//! A generated-style client call through an [`RpcTransport`] of your own: here an in-memory
//! transport that answers like a server would, so the example needs no network. In a program the
//! transport is `HttpTransport` over the `HttpClientService` port (reqwest on native, `fetch` in
//! the browser) or the WebSocket client (feature `transport-native`).
//!
//! ```bash
//! cargo run -p id_effect_rpc_client --example 010_http_client
//! ```

use id_effect::{Exit, HNil, Never, Runtime};
use id_effect_rpc_client::client::{RpcClient, RpcClientConfig, TransportKind};
use id_effect_rpc_client::contract::ProcedureKind;
use id_effect_rpc_client::service::{
  BoxFuture, RpcCallError, RpcTransport, TransportCall, TransportError, call_unary, types,
};
use id_effect_rpc_client::wire::WireExit;
use serde_json::{Value, json};

/// Answers `Greeter.greet` and refuses anything else with a 404, as a server's dispatch would.
#[derive(Clone)]
struct InMemory;

impl RpcTransport for InMemory {
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
    Box::pin(async move {
      match (call.tag.as_str(), call.payload) {
        ("Greeter.greet", Value::String(name)) => Ok(WireExit::Success {
          value: json!(format!("Hello, {name}!")),
        }),
        _ => Err(TransportError::Refused {
          status: 404,
          problem: None,
        }),
      }
    })
  }
}

fn main() {
  // Where a real client would call: the URLs of each transport.
  let config = RpcClientConfig::new("https://api.example.com").with_transport(TransportKind::Sse);
  let client = RpcClient::with_config(config);
  println!("calls go to {}", client.config().url());

  let greet = call_unary::<_, _, String, Never, HNil>(
    &InMemory,
    ProcedureKind::Query,
    "Greeter.greet",
    1,
    "Ada".to_owned(),
    types::string(),
    types::string(),
  );
  match Runtime::global().block_on(greet) {
    Exit::Success(greeting) => println!("{greeting}"),
    Exit::Failure(cause) => panic!("the call failed: {cause:?}"),
  }

  let unknown = call_unary::<_, _, String, Never, HNil>(
    &InMemory,
    ProcedureKind::Query,
    "Greeter.wave",
    1,
    "Ada".to_owned(),
    types::string(),
    types::string(),
  );
  match Runtime::global().block_on(unknown) {
    Exit::Failure(cause) => match cause.fail_option() {
      Some(RpcCallError::Transport(TransportError::Refused { status, .. })) => {
        println!("refused with {status}");
      }
      other => panic!("unexpected failure: {other:?}"),
    },
    Exit::Success(_) => panic!("an unknown procedure answered"),
  }
}
