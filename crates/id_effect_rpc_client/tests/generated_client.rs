//! `#[rpc::service]` in a crate that depends on the client and the contract, not the server
//! (a browser client, ADR 0017 §6): the contract and `<Trait>Client<T>` are emitted, and the
//! client calls through any `RpcTransport`.

use id_effect::{DynEnv, Effect, Exit, HNil, Never, Runtime};
use id_effect_rpc_client as rpc;
use id_effect_rpc_client::service::{
  BoxFuture, RpcCallError, RpcTransport, TransportCall, TransportError,
};
use id_effect_rpc_client::wire::WireExit;
use serde_json::{Value, json};

#[derive(Debug, PartialEq, rpc::RpcErrorUnion)]
enum GreetError {
  #[rpc(status = 404)]
  Unknown { name: String },
}

#[rpc::service(version = 1)]
trait Greeter {
  #[query]
  #[public]
  fn greet(&self, name: String) -> Effect<String, GreetError, DynEnv>;
}

/// Answers like a server: `Ada` is greeted, anyone else is `Unknown`.
#[derive(Clone)]
struct Fake;

impl RpcTransport for Fake {
  fn unary(&self, call: TransportCall) -> BoxFuture<Result<WireExit, TransportError>> {
    Box::pin(async move {
      assert_eq!((call.tag.as_str(), call.version), ("Greeter.greet", 1));
      Ok(match call.payload {
        Value::String(name) if name == "Ada" => WireExit::Success {
          value: json!("Hello, Ada!"),
        },
        Value::String(name) => WireExit::Failure {
          error: json!({"_tag": "Unknown", "name": name}),
        },
        _ => WireExit::Failure {
          error: json!({"_tag": "Cancelled"}),
        },
      })
    })
  }
}

#[test]
fn the_generated_client_calls_through_any_transport() {
  assert_eq!(GreeterService::contract().procedures[0].name, "greet");
  let client = GreeterService::client(Fake);
  let ok = Runtime::global().block_on(client.greet::<HNil>("Ada".into()));
  assert!(matches!(ok, Exit::Success(ref s) if s == "Hello, Ada!"));
  let unknown = Runtime::global().block_on(client.greet::<HNil>("Bob".into()));
  let Exit::Failure(cause) = unknown else {
    panic!("Bob is unknown");
  };
  assert!(matches!(
    cause.fail_option(),
    Some(RpcCallError::Typed(GreetError::Unknown { name })) if name == "Bob"
  ));
  let _: Option<Never> = None;
}
