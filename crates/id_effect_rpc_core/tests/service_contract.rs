//! `#[rpc::service]` in a crate that depends on the contract half alone (ADR 0017 §6): the trait,
//! `<Trait>Service` and its contract are emitted against `id_effect_rpc_core`; no client and no
//! server half (their crates are not dependencies here).

use id_effect::{DynEnv, Effect, Never, Stream};
use id_effect_rpc_core as rpc;
use id_effect_rpc_core::contract::{ProcedureAccess, ProcedureKind};
use id_effect_rpc_core::service::RpcService;

#[derive(Debug, rpc::RpcErrorUnion)]
enum GreetError {
  #[rpc(status = 404)]
  Unknown { name: String },
}

/// Says hello.
#[rpc::service(version = 2)]
trait Greeter {
  /// Greets someone.
  #[query]
  #[public]
  fn greet(&self, name: String) -> Effect<String, GreetError, DynEnv>;

  #[mutation]
  #[public]
  fn rename(&self, name: String) -> Effect<(), Never, DynEnv>;

  #[client_stream]
  #[public]
  fn count(&self, names: Stream<String, Never, DynEnv>) -> Effect<i64, Never, DynEnv>;

  #[server_stream(max_items = 3)]
  #[public]
  fn letters(&self, name: String) -> Effect<Stream<String, Never, DynEnv>, Never, DynEnv>;
}

#[test]
fn the_contract_half_needs_only_the_core() {
  let contract = GreeterService::contract();
  assert_eq!((contract.name.as_str(), contract.version), ("Greeter", 2));
  assert_eq!(contract.description.as_deref(), Some("Says hello."));
  assert_eq!(
    contract
      .procedures
      .iter()
      .map(|p| p.name.as_str())
      .collect::<Vec<_>>(),
    ["count", "greet", "letters", "rename"]
  );
  let greet = contract.procedure("greet").unwrap();
  assert_eq!(greet.kind, ProcedureKind::Query);
  assert_eq!(greet.access, ProcedureAccess::Public {});
  assert_eq!(greet.description.as_deref(), Some("Greets someone."));
  assert_eq!(greet.input["type"], "string");
  assert!(
    greet
      .error
      .as_ref()
      .unwrap()
      .to_string()
      .contains("Unknown")
  );
  assert!(!greet.idempotent && greet.max_items.is_none());
  assert!(contract.procedure("rename").unwrap().idempotent);
  let count = contract.procedure("count").unwrap();
  assert_eq!(
    (count.max_items, count.max_bytes),
    (
      Some(rpc::registry::DEFAULT_MAX_STREAM_ITEMS),
      Some(rpc::registry::DEFAULT_MAX_STREAM_BYTES)
    )
  );
  let letters = contract.procedure("letters").unwrap();
  assert_eq!(letters.max_items, Some(3));
  assert_eq!(<GreeterService as RpcService>::NAME, "Greeter");
  assert_eq!(GreeterService::document().services.len(), 1);
}
