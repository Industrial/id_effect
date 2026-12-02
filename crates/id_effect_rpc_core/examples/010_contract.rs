//! The portable contract half on its own: a service contract, its wire values and the JSON codec,
//! with nothing that needs a socket (this crate compiles for `wasm32-unknown-unknown`).
//!
//! ```bash
//! cargo run -p id_effect_rpc_core --example 010_contract
//! ```

use id_effect::schema;
use id_effect_rpc_core::codec::{Codec as _, Json};
use id_effect_rpc_core::contract::{
  Contract, ProcedureAccess, ProcedureContract, ProcedureKind, ServiceContract,
};
use id_effect_rpc_core::handler::WireSchema;
use id_effect_rpc_core::wire::{CallId, Cursor, WireCall, WireExit, WireResult};
use serde_json::json;

fn main() {
  // How a procedure's input and output cross the wire.
  let name = WireSchema::new(schema::string::<()>());
  let greeting = WireSchema::new(schema::string::<()>());

  // The contract a generated client is checked against.
  let greet = ProcedureContract::new(
    "greet",
    ProcedureKind::Query,
    ProcedureAccess::Public {},
    name.json_schema().clone(),
    greeting.json_schema().clone(),
  )
  .with_description("Greets someone.");
  let contract =
    Contract::new().with_service(ServiceContract::new("Greeter", 1).with_procedure(greet));
  println!("{}", contract.to_json_pretty());

  // One call and its result, through the JSON codec.
  let call = WireCall::new("Greeter.greet", json!("Ada")).with_version(1);
  let bytes = Json::encode(&call).expect("a call encodes");
  let back: WireCall = Json::decode(&bytes).expect("and decodes");
  let input = name.decode(&back.payload).expect("a string");
  let result: WireResult = WireResult::new(
    CallId::new(1).ok(),
    back.tag,
    WireExit::Success {
      value: greeting
        .encode(format!("Hello, {input}!"))
        .expect("a string"),
    },
  );
  println!(
    "{}",
    serde_json::to_string(&result).expect("a result serializes")
  );

  // Cursors are opaque text a client resumes after.
  let cursor = Cursor::events(42);
  assert_eq!(cursor.to_string().parse::<Cursor>().ok(), Some(cursor));
}
