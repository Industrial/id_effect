//! A group of procedures, served as `/rpc` routes and called in process through
//! [`LocalTransport`]: the same dispatch (version lookup, access decision, decoding, typed
//! errors) the network transports run.
//!
//! ```bash
//! cargo run -p id_effect_rpc_server --example 010_local_transport
//! ```

use id_effect::{DynEnv, Exit, HNil, Never, Runtime, succeed};
use id_effect_rpc_server::contract::ProcedureKind;
use id_effect_rpc_server::service::{LocalTransport, call_unary, types};
use id_effect_rpc_server::{Procedure, RpcGroup, RpcServer};

fn main() {
  let mut group = RpcGroup::new();
  group.query(
    Procedure::query("Greeter.greet").public(),
    types::string(),
    types::string(),
    |name: String, _env: &mut DynEnv| succeed::<_, Never, _>(format!("Hello, {name}!")),
  );
  println!(
    "{}",
    serde_json::to_string_pretty(&group.service_contract("Greeter", 1))
      .expect("a contract serializes")
  );

  // The HTTP routes a host mounts.
  let _app: axum::Router = RpcServer::new(group.clone())
    .mount_default()
    .with_state(DynEnv::new());

  // The same procedures in process.
  let transport = LocalTransport::new(group, DynEnv::new());
  let greet = call_unary::<_, _, String, Never, HNil>(
    &transport,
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
}
