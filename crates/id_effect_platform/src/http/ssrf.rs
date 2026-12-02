//! The outbound request guard (M3, ADR 0013 R6): an [`SsrfPolicy`] the reqwest client enforces
//! before it connects anywhere.
//!
//! The policy itself ([`SsrfPolicy`], [`IpCidr`], [`SsrfBlocked`], [`forbidden_range`],
//! [`DANGEROUS_ALLOW_PRIVATE_NETWORKS`]) is defined in `id_effect_platform_core` and re-exported
//! here; this module adds what needs the network stack: the DNS resolver, the connector layer and
//! the redirect policy of the reqwest client.
//!
//! [`HttpClientConfig::default`](super::HttpClientConfig::default) turns it on. Before a request
//! is sent the client checks its URL: the scheme is `http` or `https`, and a literal-IP host is
//! not in a forbidden range. Every connection a guarded client opens is checked too, so the
//! `reqwest::Client` itself (the [`reqwest`](super::reqwest) helpers hand it out) is guarded:
//! its connector refuses a literal-IP destination in a forbidden range before connecting
//! (reqwest connects to a literal IP without asking the resolver), and a host name goes through
//! the client's DNS resolver, which checks **every** address the name resolves to and refuses
//! the name if any of them is forbidden; the addresses checked are the ones the connection uses,
//! so DNS rebinding cannot swap in a private address after the check. Forbidden
//! ([`forbidden_range`]): loopback, unspecified, RFC 1918, carrier-grade NAT `100.64.0.0/10`,
//! link-local `169.254.0.0/16` and `fe80::/10` (cloud metadata `169.254.169.254`,
//! `fd00:ec2::254`), unique local `fc00::/7`, multicast, reserved and broadcast, and every
//! IPv4-mapped / IPv4-compatible IPv6 form (NAT64 and 6to4 forms of a forbidden IPv4 address
//! too).
//!
//! Exemptions come from config: [`SsrfPolicy::allow_hosts`] (a host name or literal IP, matched
//! exactly and case-insensitively; a listed name's addresses are not checked) and
//! [`SsrfPolicy::allow_cidrs`] (addresses inside the ranges pass). The policy deserializes from
//! a config section:
//!
//! ```toml
//! allow_hosts = ["sendgrid.internal", "127.0.0.1"]
//! allow_cidrs = ["10.20.0.0/16"]
//! ```
//!
//! [`SsrfPolicy::dangerous_allow_private_networks`] turns the range check off (schemes are still
//! checked) and records the opt-out in the posture registry
//! ([`id_effect::observability::posture`]).
//!
//! Redirects are not followed unless
//! [`HttpClientConfig::follow_redirects`](super::HttpClientConfig::follow_redirects) allows them,
//! and then every hop is checked like the first request. Behind an HTTP proxy
//! (`HTTP_PROXY` / `HTTPS_PROXY`) the proxy resolves host names, so the guard checks literal-IP
//! destinations (refused before the proxy is contacted) and a proxy named by host name (through
//! the resolver) only; a proxy configured as a literal IP is used as given.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use ::reqwest::dns::{Addrs, Name, Resolve, Resolving};

pub use id_effect_platform_core::http::ssrf::{
  DANGEROUS_ALLOW_PRIVATE_NETWORKS, IpCidr, SsrfBlocked, SsrfPolicy, forbidden_range,
};

/// A DNS lookup: the addresses of a host name.
type Lookup = Arc<
  dyn Fn(String) -> Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send>> + Send + Sync,
>;

/// The client's DNS resolver: the system lookup, then [`SsrfPolicy::check_resolved`] over every
/// address before reqwest may connect to one.
pub(super) struct GuardedResolver {
  policy: Arc<SsrfPolicy>,
  lookup: Lookup,
}

impl GuardedResolver {
  pub(super) fn new(policy: Arc<SsrfPolicy>) -> Self {
    Self::with_lookup(
      policy,
      Arc::new(|host| {
        Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), 0)).await?.collect()) })
      }),
    )
  }

  fn with_lookup(policy: Arc<SsrfPolicy>, lookup: Lookup) -> Self {
    Self { policy, lookup }
  }
}

impl Resolve for GuardedResolver {
  fn resolve(&self, name: Name) -> Resolving {
    let policy = Arc::clone(&self.policy);
    let host = name.as_str().to_owned();
    let lookup = (self.lookup)(host.clone());
    Box::pin(async move {
      let addrs = lookup.await?;
      policy.check_resolved(&host, addrs.iter().map(SocketAddr::ip))?;
      Ok(Box::new(addrs.into_iter()) as Addrs)
    })
  }
}

/// The error type of reqwest's connector services.
type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The client's connector layer ([`::reqwest::ClientBuilder::connector_layer`]): refuses a
/// connection to a literal-IP destination in a forbidden range before it is opened. reqwest
/// connects to a literal IP without asking the resolver; a host name passes here and is checked
/// by [`GuardedResolver`] (not resolved twice). The layer sees the request's destination, never
/// a proxy's address: proxying happens below it.
#[derive(Clone)]
pub(super) struct GuardedConnectLayer {
  policy: Arc<SsrfPolicy>,
}

impl GuardedConnectLayer {
  pub(super) fn new(policy: Arc<SsrfPolicy>) -> Self {
    Self { policy }
  }
}

impl<S> tower_layer::Layer<S> for GuardedConnectLayer {
  type Service = GuardedConnect<S>;

  fn layer(&self, inner: S) -> Self::Service {
    GuardedConnect {
      policy: Arc::clone(&self.policy),
      inner,
    }
  }
}

/// The connector service of [`GuardedConnectLayer`].
#[derive(Clone)]
pub(super) struct GuardedConnect<S> {
  policy: Arc<SsrfPolicy>,
  inner: S,
}

/// The host of the destination reqwest hands its connector layers. Its type keeps the URI
/// private and shows it only through `Debug` (`Unnameable(http://169.254.169.254/)`), so the
/// host is read from there; `None` when it cannot be, and the connection is then refused.
fn destination_host(dst: &str) -> Option<String> {
  let uri = dst
    .strip_prefix("Unnameable(")
    .and_then(|rest| rest.strip_suffix(')'))
    .unwrap_or(dst);
  let uri: http::Uri = uri.parse().ok()?;
  uri.host().map(str::to_owned)
}

impl<S, Dst> tower_service::Service<Dst> for GuardedConnect<S>
where
  S: tower_service::Service<Dst, Error = BoxError>,
  S::Response: Send + 'static,
  S::Future: Send + 'static,
  Dst: fmt::Debug,
{
  type Response = S::Response;
  type Error = BoxError;
  type Future = Pin<Box<dyn Future<Output = Result<S::Response, BoxError>> + Send>>;

  fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
    self.inner.poll_ready(cx)
  }

  fn call(&mut self, dst: Dst) -> Self::Future {
    let checked = match destination_host(&format!("{dst:?}")) {
      Some(host) => self.policy.check_host(&host),
      None => Err(SsrfBlocked::new(format!(
        "cannot read the destination of {dst:?}"
      ))),
    };
    match checked {
      Ok(()) => Box::pin(self.inner.call(dst)),
      Err(blocked) => Box::pin(std::future::ready(Err(BoxError::from(blocked)))),
    }
  }
}

/// The redirect policy: none when `max` is 0, else up to `max` hops, each checked against
/// `policy` ([`SsrfPolicy::check_parsed`]; a host name is checked again when it resolves).
pub(super) fn redirect_policy(policy: Arc<SsrfPolicy>, max: usize) -> ::reqwest::redirect::Policy {
  if max == 0 {
    return ::reqwest::redirect::Policy::none();
  }
  ::reqwest::redirect::Policy::custom(move |attempt| {
    if attempt.previous().len() > max {
      let too_many = format!("too many redirects (max {max})");
      return attempt.error(too_many);
    }
    match policy.check_parsed(attempt.url()) {
      Ok(()) => attempt.follow(),
      Err(blocked) => attempt.error(blocked),
    }
  })
}

/// The [`SsrfBlocked`] behind a failed send (the connector's, the resolver's or a redirect
/// hop's), if any.
pub(super) fn blocked_by(err: &::reqwest::Error) -> Option<SsrfBlocked> {
  let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(err);
  while let Some(e) = cause {
    if let Some(blocked) = e.downcast_ref::<SsrfBlocked>() {
      return Some(blocked.clone());
    }
    cause = e.source();
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ip(s: &str) -> std::net::IpAddr {
    s.parse().unwrap()
  }

  #[test]
  fn the_policy_is_reachable_at_its_old_path() {
    let policy = SsrfPolicy::new().allow_cidrs(["10.20.0.0/16".parse::<IpCidr>().unwrap()]);
    assert!(policy.check_url("http://10.20.1.1/").is_ok());
    assert!(forbidden_range(ip("127.0.0.1")).is_some());
    assert!(DANGEROUS_ALLOW_PRIVATE_NETWORKS.ends_with("dangerous_allow_private_networks"));
    assert_eq!(SsrfBlocked::new("x").reason(), "x");
  }

  /// A resolver whose lookup answers `addrs` for every name.
  fn fake(policy: SsrfPolicy, addrs: &[&str]) -> GuardedResolver {
    let addrs: Vec<SocketAddr> = addrs.iter().map(|a| SocketAddr::new(ip(a), 0)).collect();
    GuardedResolver::with_lookup(
      Arc::new(policy),
      Arc::new(move |_| {
        let addrs = addrs.clone();
        Box::pin(async move { Ok(addrs) })
      }),
    )
  }

  async fn resolve(resolver: &GuardedResolver, host: &str) -> Result<Vec<SocketAddr>, String> {
    match resolver.resolve(host.parse().unwrap()).await {
      Ok(addrs) => Ok(addrs.collect()),
      Err(e) => Err(e.to_string()),
    }
  }

  #[tokio::test]
  async fn resolver_refuses_a_name_with_any_forbidden_address() {
    let mixed = fake(SsrfPolicy::new(), &["93.184.215.14", "169.254.169.254"]);
    let err = resolve(&mixed, "rebind.example").await.unwrap_err();
    assert!(err.contains("169.254.169.254"), "{err}");
    let public = fake(SsrfPolicy::new(), &["93.184.215.14", "2606:4700::1111"]);
    assert_eq!(resolve(&public, "example.com").await.unwrap().len(), 2);
    let allowed = fake(
      SsrfPolicy::new().allow_hosts(["Rebind.Example."]),
      &["10.0.0.1"],
    );
    assert_eq!(resolve(&allowed, "rebind.example").await.unwrap().len(), 1);
  }

  #[test]
  fn connector_reads_the_destination_host() {
    let host = |dst: &str| destination_host(dst);
    assert_eq!(
      host("Unnameable(http://169.254.169.254/)").as_deref(),
      Some("169.254.169.254")
    );
    assert_eq!(
      host("Unnameable(https://[::1]:8443/)").as_deref(),
      Some("[::1]")
    );
    assert_eq!(
      host("http://example.com:80/").as_deref(),
      Some("example.com")
    );
    assert_eq!(host("Unnameable(/no-host)"), None);
    let policy = SsrfPolicy::new();
    assert!(policy.check_host("[::1]").is_err());
    assert!(policy.check_host("169.254.169.254").is_err());
    assert!(policy.check_host("example.com").is_ok());
  }

  #[tokio::test]
  async fn system_resolver_checks_localhost() {
    let resolver = GuardedResolver::new(Arc::new(SsrfPolicy::new()));
    let err = resolve(&resolver, "localhost").await.unwrap_err();
    assert!(err.contains("loopback"), "{err}");
  }
}
