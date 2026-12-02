//! The contract half of what `#[rpc::service]` generates against (ADR 0014 D11, design note §1
//! and §4): the wire schemas of procedure types, typed error unions, and [`RpcService`].
//!
//! The attribute turns a trait of procedures into a service. The parts it generates here need
//! nothing but this crate: the handler trait, `GreeterService` with its name, version and
//! [`contract`](RpcService::contract), and the error unions of `#[derive(RpcErrorUnion)]`
//! ([`RpcErrorStatus`](crate::RpcErrorStatus), [`RpcErrorUnion`] and [`RpcErrorDecode`]). The
//! generated client (`id_effect_rpc_client::service`) and the registration and server
//! (`id_effect_rpc_server::service`) are emitted when their crates are dependencies; the
//! `id_effect_rpc` facade brings all three.
//!
//! Inputs, outputs, stream items and error fields cross the wire through [`types`]: `String`,
//! `bool`, `i64`, `f64`, `()`, `Option<T>` and `Vec<T>` are built in, and any other type must
//! implement [`RpcSchema`] — which every `#[derive(id_effect::Schema)]` struct does.
//!
//! ```rust
//! use id_effect_rpc_core::service::{RpcErrorDecode, types};
//! use id_effect_rpc_core::{RpcError, RpcErrorUnion as _};
//! use serde_json::json;
//!
//! let names = types::vec(types::string());
//! assert_eq!(names.decode(&json!(["Ada"])).unwrap(), ["Ada"]);
//! let wire = RpcError::not_found("no such greeter").to_wire();
//! assert!(RpcError::from_wire(&wire).is_some());
//! ```

use id_effect::Never;
use id_effect::schema::HasSchema;
use serde_json::Value;

use crate::contract::{Contract, ServiceContract};
use crate::error::RpcError;
use crate::error_union::RpcErrorUnion;
use crate::handler::{IntoWireJson, WireSchema};

// ---------------------------------------------------------------------------------------------
// Types on the wire
// ---------------------------------------------------------------------------------------------

/// A type that crosses the RPC wire through its own Schema: every `#[derive(id_effect::Schema)]`
/// struct, and any `HasSchema<A = Self>` type whose wire form is JSON-like.
#[diagnostic::on_unimplemented(
  message = "`{Self}` cannot cross the RPC wire: it has no Schema",
  label = "a procedure input, output, stream item or error field",
  note = "derive it: `#[derive(id_effect::Schema)]` on the struct (or implement `id_effect::schema::HasSchema` with `A = Self`); `String`, `bool`, `i64`, `f64`, `()`, `Option<T>` and `Vec<T>` are built in"
)]
pub trait RpcSchema: Sized + Send + 'static {
  /// How the type is decoded, encoded and described.
  fn wire_schema() -> WireSchema<Self>;
}

impl<T> RpcSchema for T
where
  T: HasSchema<A = T> + Send + 'static,
  T::I: IntoWireJson,
{
  fn wire_schema() -> WireSchema<T> {
    WireSchema::of()
  }
}

/// `schema` without `$schema`, its `$defs` moved into `defs`: a subschema whose `#/$defs/…`
/// references resolve once `defs` sits at the root of the composite ([`with_defs`]).
fn hoist_defs(mut schema: Value, defs: &mut serde_json::Map<String, Value>) -> Value {
  if let Value::Object(map) = &mut schema {
    map.remove("$schema");
    if let Some(Value::Object(inner)) = map.remove("$defs") {
      defs.extend(inner);
    }
  }
  schema
}

/// `schema` with `defs` as its `$defs` (none when empty).
fn with_defs(mut schema: Value, defs: serde_json::Map<String, Value>) -> Value {
  if !defs.is_empty()
    && let Value::Object(map) = &mut schema
  {
    map.insert("$defs".to_owned(), Value::Object(defs));
  }
  schema
}

/// The [`WireSchema`]s the macros build for procedure types and error fields.
pub mod types {
  use id_effect::schema;
  use id_effect::schema::json_schema_export::DIALECT;
  use serde_json::{Map, Value, json};

  use super::RpcSchema;
  use crate::handler::WireSchema;
  use crate::wire::InputIssue;

  fn issue(path: String, message: &str) -> InputIssue {
    InputIssue {
      path,
      message: message.to_owned(),
    }
  }

  /// A JSON string.
  pub fn string() -> WireSchema<String> {
    WireSchema::new(schema::string::<()>())
  }

  /// A JSON integer.
  pub fn i64() -> WireSchema<i64> {
    WireSchema::new(schema::i64::<()>())
  }

  /// A JSON number.
  pub fn f64() -> WireSchema<f64> {
    WireSchema::new(schema::f64::<()>())
  }

  /// A JSON boolean.
  pub fn bool() -> WireSchema<bool> {
    WireSchema::new(schema::bool_::<()>())
  }

  /// `null` (a procedure without input or output).
  pub fn unit() -> WireSchema<()> {
    WireSchema::from_fns(
      |v| {
        if v.is_null() {
          Ok(())
        } else {
          Err(vec![issue(String::new(), "expected null")])
        }
      },
      |()| Ok(Value::Null),
      json!({"$schema": DIALECT, "type": "null"}),
    )
  }

  /// `inner` or `null` (a missing error field decodes as `null`).
  pub fn option<T: Send + 'static>(inner: WireSchema<T>) -> WireSchema<Option<T>> {
    let mut defs = Map::new();
    let item = super::hoist_defs(inner.json_schema().clone(), &mut defs);
    let json_schema = super::with_defs(
      json!({"$schema": DIALECT, "anyOf": [item, {"type": "null"}]}),
      defs,
    );
    let encoder = inner.clone();
    WireSchema::from_fns(
      move |v| {
        if v.is_null() {
          Ok(None)
        } else {
          inner.decode(v).map(Some)
        }
      },
      move |value| value.map_or(Ok(Value::Null), |v| encoder.encode(v)),
      json_schema,
    )
  }

  /// A JSON array of `inner` (every item's issues at once, paths prefixed by the index).
  pub fn vec<T: Send + 'static>(inner: WireSchema<T>) -> WireSchema<Vec<T>> {
    let mut defs = Map::new();
    let item = super::hoist_defs(inner.json_schema().clone(), &mut defs);
    let json_schema = super::with_defs(
      json!({"$schema": DIALECT, "type": "array", "items": item}),
      defs,
    );
    let encoder = inner.clone();
    WireSchema::from_fns(
      move |v| {
        let Some(items) = v.as_array() else {
          return Err(vec![issue(String::new(), "expected an array")]);
        };
        let mut out = Vec::with_capacity(items.len());
        let mut issues = Vec::new();
        for (i, item) in items.iter().enumerate() {
          match inner.decode(item) {
            Ok(value) => out.push(value),
            Err(errors) => issues.extend(
              errors
                .into_iter()
                .map(|e| issue(format!("/{i}{}", e.path), &e.message)),
            ),
          }
        }
        if issues.is_empty() {
          Ok(out)
        } else {
          Err(issues)
        }
      },
      move |values| {
        values
          .into_iter()
          .map(|v| encoder.encode(v))
          .collect::<Result<Vec<_>, _>>()
          .map(Value::Array)
      },
      json_schema,
    )
  }

  /// `T`'s own schema ([`RpcSchema`]).
  pub fn of<T: RpcSchema>() -> WireSchema<T> {
    T::wire_schema()
  }
}

// ---------------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------------

/// Reading a typed error back from its wire value (the client side of [`RpcErrorUnion`]).
pub trait RpcErrorDecode: Sized {
  /// The error `value` (`{"_tag": …}`) stands for, `None` when it is not a member of the union.
  fn from_wire(value: &Value) -> Option<Self>;
}

/// No value is a member of the empty union.
impl RpcErrorDecode for Never {
  fn from_wire(_value: &Value) -> Option<Self> {
    None
  }
}

/// The four contract variants of the labs [`RpcError`] (`Internal` never reaches a client).
impl RpcErrorDecode for RpcError {
  fn from_wire(value: &Value) -> Option<Self> {
    let message = value.get("message").and_then(Value::as_str)?.to_owned();
    match value.get("_tag").and_then(Value::as_str)? {
      "InvalidArgument" => Some(Self::invalid_argument(message)),
      "NotFound" => Some(Self::not_found(message)),
      "AlreadyExists" => Some(Self::already_exists(message)),
      "Unauthenticated" => Some(Self::unauthenticated(message)),
      _ => None,
    }
  }
}

/// A procedure's error type: a union the server sends ([`RpcErrorUnion`]) and the generated
/// client reads back ([`RpcErrorDecode`]).
#[diagnostic::on_unimplemented(
  message = "`{Self}` is not an RPC error union",
  label = "the procedure's error type",
  note = "derive it: `#[derive(id_effect_rpc::RpcErrorUnion)]` on an enum of unit or named-field variants, or use `id_effect::Never` for a procedure that cannot fail"
)]
pub trait RpcServiceError: RpcErrorUnion + RpcErrorDecode {}

impl<T: RpcErrorUnion + RpcErrorDecode> RpcServiceError for T {}

// ---------------------------------------------------------------------------------------------
// Services
// ---------------------------------------------------------------------------------------------

/// A service generated by `#[rpc::service]`.
pub trait RpcService {
  /// The service name (the trait name unless `name = "…"` is given).
  const NAME: &'static str;
  /// The contract version (`version = N`).
  const VERSION: u32;

  /// This version's contract: what a registration of it serves.
  fn contract() -> ServiceContract;

  /// A contract document holding only this service ([`Contract::with_service`] adds more).
  fn document() -> Contract {
    Contract::new().with_service(Self::contract())
  }
}

// Macro support
// ---------------------------------------------------------------------------------------------

/// Paths the macros expand to. Not a public API.
#[doc(hidden)]
pub mod __private {
  pub use http::StatusCode;
  pub use id_effect::{DynEnv, Effect, Stream, die};
  pub use serde_json::{Map, Value};

  use serde_json::json;

  use super::RpcServiceError;
  use crate::handler::WireSchema;

  /// The status `code` (validated by the macro).
  pub fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST)
  }

  /// A field's wire value (`null` when it does not encode, which the server answers as a
  /// fault only if the whole union is then malformed).
  pub fn encode_field<T: 'static>(schema: &WireSchema<T>, value: T) -> Value {
    schema.encode(value).unwrap_or(Value::Null)
  }

  /// Field `name` of an error value (a missing field decodes from `null`).
  pub fn decode_field<T: 'static>(error: &Value, name: &str, schema: &WireSchema<T>) -> Option<T> {
    schema.decode(error.get(name).unwrap_or(&Value::Null)).ok()
  }

  /// The `_tag` of an error value.
  pub fn tag_of(value: &Value) -> Option<&str> {
    value.get("_tag").and_then(Value::as_str)
  }

  /// One member of an error union: `{"_tag": tag, …fields}`.
  pub fn variant_schema(tag: &str, fields: Vec<(&str, Value, bool)>) -> Value {
    let mut properties = Map::new();
    properties.insert("_tag".to_owned(), json!({"const": tag}));
    let mut required = vec![Value::from("_tag")];
    let mut defs = Map::new();
    for (name, schema, is_required) in fields {
      properties.insert(name.to_owned(), super::hoist_defs(schema, &mut defs));
      if is_required {
        required.push(Value::from(name));
      }
    }
    super::with_defs(
      json!({"type": "object", "properties": properties, "required": required}),
      defs,
    )
  }

  /// The union of `variants` (`None` when every variant is internal).
  pub fn union_schema(variants: Vec<Value>) -> Option<Value> {
    if variants.is_empty() {
      return None;
    }
    let mut defs = Map::new();
    let variants: Vec<Value> = variants
      .into_iter()
      .map(|v| super::hoist_defs(v, &mut defs))
      .collect();
    Some(super::with_defs(json!({"oneOf": variants}), defs))
  }

  /// A schema whose type may or may not have serde: `(&SerdeProbe(s)).wire_schema()` is
  /// `s.with_serde()` ([`WithSerde`]) when `T: Serialize + DeserializeOwned`, else `s`
  /// ([`WithoutSerde`]); method resolution tries the by-reference impl first.
  pub struct SerdeProbe<T>(pub WireSchema<T>);

  /// The serde case of [`SerdeProbe`]: the procedure is served over postcard too.
  pub trait WithSerde<T> {
    /// The schema with its typed codec.
    fn wire_schema(&self) -> WireSchema<T>;
  }

  impl<T> WithSerde<T> for SerdeProbe<T>
  where
    T: serde::Serialize + serde::de::DeserializeOwned + 'static,
  {
    fn wire_schema(&self) -> WireSchema<T> {
      self.0.clone().with_serde()
    }
  }

  /// The fallback of [`SerdeProbe`]: JSON only.
  pub trait WithoutSerde<T> {
    /// The schema as it is.
    fn wire_schema(&self) -> WireSchema<T>;
  }

  impl<T: 'static> WithoutSerde<T> for &SerdeProbe<T> {
    fn wire_schema(&self) -> WireSchema<T> {
      self.0.clone()
    }
  }

  /// Checks that `E` is an error union.
  pub fn assert_error<E: RpcServiceError>() {}

  /// The contract entry of one procedure, as a registration of it records it (the contract half
  /// of `#[rpc::service]`, which needs no registry): a mutation is idempotent, and the stream
  /// limits are recorded for client streams and wherever they are declared.
  #[allow(clippy::too_many_arguments)]
  pub fn procedure_contract(
    name: &str,
    kind: crate::contract::ProcedureKind,
    access: crate::contract::ProcedureAccess,
    input: &Value,
    output: &Value,
    error: Option<Value>,
    description: Option<&str>,
    max_items: Option<u64>,
    max_bytes: Option<u64>,
  ) -> crate::contract::ProcedureContract {
    let mut procedure =
      crate::contract::ProcedureContract::new(name, kind, access, input.clone(), output.clone());
    procedure.error = error;
    procedure.description = description.map(str::to_owned);
    procedure.idempotent = kind == crate::contract::ProcedureKind::Mutation;
    procedure.max_items = max_items;
    procedure.max_bytes = max_bytes;
    procedure
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn built_in_types_round_trip_and_describe_themselves() {
    assert_eq!(types::string().decode(&json!("a")).unwrap(), "a");
    assert_eq!(types::i64().encode(3).unwrap(), json!(3));
    assert_eq!(types::f64().decode(&json!(1.5)).unwrap(), 1.5);
    assert!(types::bool().decode(&json!(true)).unwrap());
    assert!(types::unit().decode(&Value::Null).is_ok());
    assert_eq!(
      types::unit().decode(&json!(1)).unwrap_err()[0].message,
      "expected null"
    );
    assert_eq!(types::unit().encode(()).unwrap(), Value::Null);
    assert_eq!(types::unit().json_schema()["type"], "null");

    let opt = types::option(types::i64());
    assert_eq!(opt.decode(&Value::Null).unwrap(), None);
    assert_eq!(opt.decode(&json!(2)).unwrap(), Some(2));
    assert_eq!(opt.encode(None).unwrap(), Value::Null);
    assert_eq!(opt.encode(Some(4)).unwrap(), json!(4));
    assert_eq!(opt.json_schema()["anyOf"][1], json!({"type": "null"}));

    let list = types::vec(types::string());
    assert_eq!(list.decode(&json!(["a", "b"])).unwrap(), ["a", "b"]);
    assert_eq!(list.encode(vec!["x".into()]).unwrap(), json!(["x"]));
    assert_eq!(
      list.decode(&json!(1)).unwrap_err()[0].message,
      "expected an array"
    );
    let issues = list.decode(&json!(["a", 1, 2])).unwrap_err();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].path, "/1");
    assert_eq!(list.json_schema()["type"], "array");
    let failing = types::vec(WireSchema::<i64>::from_fns(
      |_| Ok(1),
      |_| Err("no".to_owned()),
      json!({}),
    ));
    assert!(failing.encode(vec![1]).is_err());
  }

  #[test]
  fn composites_hoist_defs_to_their_root() {
    let inner = WireSchema::<i64>::from_fns(
      |_| Ok(1),
      |_| Ok(json!(1)),
      json!({"$schema": "x", "$ref": "#/$defs/A", "$defs": {"A": {"type": "integer"}}}),
    );
    let opt = types::option(inner.clone());
    assert_eq!(
      opt.json_schema(),
      &json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "anyOf": [{"$ref": "#/$defs/A"}, {"type": "null"}],
        "$defs": {"A": {"type": "integer"}}
      })
    );
    assert_eq!(
      types::vec(inner).json_schema()["$defs"]["A"]["type"],
      "integer"
    );
    let variant = __private::variant_schema("V", vec![("a", opt.json_schema().clone(), true)]);
    assert!(variant["$defs"]["A"].is_object());
    assert!(variant["properties"]["a"].get("$defs").is_none());
    let union = __private::union_schema(vec![variant]).unwrap();
    assert!(union["$defs"]["A"].is_object());
    assert!(union["oneOf"][0].get("$defs").is_none());
    assert_eq!(
      hoist_defs(json!(true), &mut serde_json::Map::new()),
      json!(true)
    );
    let defs = [("A".to_owned(), json!(1))].into_iter().collect();
    assert_eq!(with_defs(json!(true), defs), json!(true));
  }

  #[test]
  fn labs_rpc_error_and_never_decode() {
    for err in [
      RpcError::invalid_argument("a"),
      RpcError::not_found("b"),
      RpcError::already_exists("c"),
      RpcError::unauthenticated("d"),
    ] {
      let back = RpcError::from_wire(&err.to_wire()).expect("a contract variant");
      assert_eq!(back.to_wire(), err.to_wire());
    }
    assert!(RpcError::from_wire(&RpcError::internal("x").to_wire()).is_none());
    assert!(RpcError::from_wire(&json!({"_tag": "NotFound"})).is_none());
    assert!(Never::from_wire(&json!({"_tag": "A"})).is_none());
  }

  #[test]
  fn private_helpers_build_union_members() {
    use __private::*;
    assert_eq!(status(404), StatusCode::NOT_FOUND);
    assert_eq!(status(42), StatusCode::BAD_REQUEST);
    assert_eq!(encode_field(&types::i64(), 3), json!(3));
    let bad = WireSchema::<i64>::from_fns(|_| Ok(1), |_| Err("no".into()), json!({}));
    assert_eq!(encode_field(&bad, 1), Value::Null);
    let value = json!({"_tag": "A", "n": 2});
    assert_eq!(decode_field(&value, "n", &types::i64()), Some(2));
    assert_eq!(
      decode_field(&value, "m", &types::option(types::i64())),
      Some(None)
    );
    assert_eq!(tag_of(&value), Some("A"));
    let schema = variant_schema(
      "A",
      vec![
        ("n", json!({"type": "integer"}), true),
        ("m", json!({}), false),
      ],
    );
    assert_eq!(schema["required"], json!(["_tag", "n"]));
    assert_eq!(schema["properties"]["_tag"], json!({"const": "A"}));
    assert!(union_schema(vec![]).is_none());
    assert_eq!(union_schema(vec![json!(1)]).unwrap(), json!({"oneOf": [1]}));
    assert_error::<Never>();
  }
}
