//! Wire values: how a procedure's inputs, outputs, stream items and error fields cross the wire.
//!
//! A [`WireSchema`] pairs an `id_effect` [`Schema`] with its JSON Schema (2020-12) and the
//! decode/encode functions the transports call; [`IntoWireJson`] renders a Schema's wire type as
//! JSON. The server's handler shapes (`id_effect_rpc_server::handler`) and the generated clients
//! both go through them.
//!
//! ```rust
//! use id_effect::schema;
//! use id_effect_rpc_core::handler::WireSchema;
//! use serde_json::json;
//!
//! let text = WireSchema::new(schema::string::<()>());
//! assert_eq!(text.encode("hi".to_owned()).unwrap(), json!("hi"));
//! assert_eq!(text.decode(&json!("hi")).unwrap(), "hi");
//! assert_eq!(text.decode(&json!(1)).unwrap_err().len(), 1);
//! ```

use std::sync::Arc;

use id_effect::schema::data::EffectData;
use id_effect::schema::serde_bridge::unknown_from_serde_json;
use id_effect::schema::{HasSchema, Schema, Unknown};
use serde_json::Value;

use crate::serialization::StructWireJson;
use crate::wire::InputIssue;

// ---------------------------------------------------------------------------------------------
// Wire values
// ---------------------------------------------------------------------------------------------

/// A Schema wire type that renders as JSON ([`WireSchema::new`]).
pub trait IntoWireJson {
  /// The JSON form.
  fn into_wire_json(self) -> Value;
}

impl IntoWireJson for Unknown {
  fn into_wire_json(self) -> Value {
    json_from_unknown(self)
  }
}

impl IntoWireJson for String {
  fn into_wire_json(self) -> Value {
    Value::String(self)
  }
}

impl IntoWireJson for i64 {
  fn into_wire_json(self) -> Value {
    Value::from(self)
  }
}

impl IntoWireJson for f64 {
  fn into_wire_json(self) -> Value {
    Value::from(self)
  }
}

impl IntoWireJson for bool {
  fn into_wire_json(self) -> Value {
    Value::Bool(self)
  }
}

impl IntoWireJson for () {
  fn into_wire_json(self) -> Value {
    Value::Null
  }
}

impl<T: IntoWireJson> IntoWireJson for Option<T> {
  fn into_wire_json(self) -> Value {
    self.map_or(Value::Null, IntoWireJson::into_wire_json)
  }
}

impl<T: IntoWireJson> IntoWireJson for Vec<T> {
  fn into_wire_json(self) -> Value {
    Value::Array(self.into_iter().map(IntoWireJson::into_wire_json).collect())
  }
}

type DecodeFn<T> = Arc<dyn Fn(&Value) -> Result<T, Vec<InputIssue>> + Send + Sync>;
type DecodeOwnedFn<T> = Arc<dyn Fn(Value) -> Result<T, Vec<InputIssue>> + Send + Sync>;
type EncodeFn<T> = Arc<dyn Fn(T) -> Result<Value, String> + Send + Sync>;

/// How one input, output or item type crosses the wire: decode from JSON (every Schema issue at
/// once), encode to JSON, and its JSON Schema for the contract.
///
/// Cloning is cheap (reference counts only): the erased handlers clone their schemas per call.
pub struct WireSchema<T> {
  decode: DecodeFn<T>,
  decode_owned: DecodeOwnedFn<T>,
  encode: EncodeFn<T>,
  json_schema: Arc<Value>,
  typed: Option<crate::codec::TypedCodec>,
}

impl<T> Clone for WireSchema<T> {
  fn clone(&self) -> Self {
    Self {
      decode: self.decode.clone(),
      decode_owned: self.decode_owned.clone(),
      encode: self.encode.clone(),
      json_schema: self.json_schema.clone(),
      typed: self.typed.clone(),
    }
  }
}

impl<T> std::fmt::Debug for WireSchema<T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("WireSchema")
      .field("json_schema", &self.json_schema)
      .finish_non_exhaustive()
  }
}

/// A dot-separated Schema path as a JSON Pointer (`items.0.name` → `/items/0/name`).
pub fn json_pointer(path: &str) -> String {
  if path.is_empty() {
    return String::new();
  }
  path.split('.').fold(String::new(), |mut out, segment| {
    out.push('/');
    out.push_str(&segment.replace('~', "~0").replace('/', "~1"));
    out
  })
}

/// Decode `value` with `schema`, every issue as a JSON Pointer (macro and server support).
#[doc(hidden)]
pub fn decode_with<T, I, E>(schema: &Schema<T, I, E>, value: &Value) -> Result<T, Vec<InputIssue>> {
  decode_owned_with(schema, value.clone())
}

/// [`decode_with`] of a value the caller gives up (no copy of the input tree).
#[doc(hidden)]
pub fn decode_owned_with<T, I, E>(
  schema: &Schema<T, I, E>,
  value: Value,
) -> Result<T, Vec<InputIssue>> {
  schema
    .decode_unknown_all(&unknown_from_serde_json(value))
    .map_err(|errors| {
      errors
        .issues
        .into_iter()
        .map(|e| InputIssue {
          path: json_pointer(&e.path),
          message: e.message,
        })
        .collect()
    })
}

/// [`serde_json_from_unknown`](id_effect::schema::serde_bridge::serde_json_from_unknown) of a
/// value the caller gives up: strings and keys move instead of being copied. Non-finite numbers
/// map to `null`, as there.
#[doc(hidden)]
pub fn json_from_unknown(value: Unknown) -> Value {
  match value {
    Unknown::Null => Value::Null,
    Unknown::Bool(b) => Value::Bool(b),
    Unknown::I64(n) => Value::from(n),
    Unknown::F64(x) => serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number),
    Unknown::String(s) => Value::String(s),
    Unknown::Array(items) => Value::Array(items.into_iter().map(json_from_unknown).collect()),
    Unknown::Object(map) => Value::Object(
      map
        .into_iter()
        .map(|(k, v)| (k, json_from_unknown(v)))
        .collect(),
    ),
  }
}

impl<T: 'static> WireSchema<T> {
  /// From any Schema whose wire type renders as JSON ([`IntoWireJson`]: `Unknown`, the
  /// primitives, `Option`, `Vec`).
  pub fn new<I, E>(schema: Schema<T, I, E>) -> Self
  where
    I: IntoWireJson + 'static,
    E: EffectData + 'static,
  {
    let json_schema = Arc::new(schema.json_schema());
    let schema = Arc::new(schema);
    let owned = schema.clone();
    let encoder = schema.clone();
    Self {
      decode: Arc::new(move |v| decode_with(&schema, v)),
      decode_owned: Arc::new(move |v| decode_owned_with(&owned, v)),
      encode: Arc::new(move |t| Ok(encoder.encode(t).into_wire_json())),
      json_schema,
      typed: None,
    }
  }

  /// `T`'s own schema (a `#[derive(Schema)]` type).
  pub fn of() -> Self
  where
    T: HasSchema<A = T>,
    T::I: IntoWireJson,
  {
    Self::new(T::schema())
  }

  /// A tuple Schema (`schema::struct_`) encoded as an object whose members are named by
  /// `fields`, in order.
  pub fn with_fields<I, E>(schema: Schema<T, I, E>, fields: &'static [&'static str]) -> Self
  where
    I: StructWireJson + 'static,
    E: EffectData + 'static,
  {
    let json_schema = Arc::new(schema.json_schema());
    let schema = Arc::new(schema);
    let owned = schema.clone();
    let encoder = schema.clone();
    Self {
      decode: Arc::new(move |v| decode_with(&schema, v)),
      decode_owned: Arc::new(move |v| decode_owned_with(&owned, v)),
      encode: Arc::new(move |t| encoder.encode(t).to_json_object(fields)),
      json_schema,
      typed: None,
    }
  }

  /// From its three parts (a codec bridge, or a type without a Schema).
  pub fn from_fns(
    decode: impl Fn(&Value) -> Result<T, Vec<InputIssue>> + Send + Sync + 'static,
    encode: impl Fn(T) -> Result<Value, String> + Send + Sync + 'static,
    json_schema: Value,
  ) -> Self {
    let decode: DecodeFn<T> = Arc::new(decode);
    let by_ref = decode.clone();
    Self {
      decode,
      decode_owned: Arc::new(move |v| by_ref(&v)),
      encode: Arc::new(encode),
      json_schema: Arc::new(json_schema),
      typed: None,
    }
  }

  /// Also carry `T` through serde, so codecs that are not self-describing (postcard) can
  /// decode and encode it ([`TypedCodec`](crate::codec::TypedCodec)). The Schema still
  /// validates what such a codec decodes. `T`'s serde form is its binary wire form.
  #[must_use]
  pub fn with_serde(mut self) -> Self
  where
    T: serde::Serialize + serde::de::DeserializeOwned,
  {
    self.typed = None;
    self.typed = Some(crate::codec::TypedCodec::of(&self));
    self
  }

  /// The typed bridge ([`WireSchema::with_serde`]), if any.
  pub fn typed_codec(&self) -> Option<&crate::codec::TypedCodec> {
    self.typed.as_ref()
  }

  /// Decode `value`, collecting every issue.
  pub fn decode(&self, value: &Value) -> Result<T, Vec<InputIssue>> {
    (self.decode)(value)
  }

  /// [`WireSchema::decode`] of a value the caller gives up: a Schema-built wire schema decodes
  /// it without copying it first (the erased handlers own their inputs).
  pub fn decode_value(&self, value: Value) -> Result<T, Vec<InputIssue>> {
    (self.decode_owned)(value)
  }

  /// Encode `value`.
  pub fn encode(&self, value: T) -> Result<Value, String> {
    (self.encode)(value)
  }

  /// The JSON Schema (2020-12).
  pub fn json_schema(&self) -> &Value {
    &self.json_schema
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use id_effect::schema;
  use serde_json::json;

  #[test]
  fn wire_json_renders_schema_wire_types() {
    assert_eq!(Unknown::I64(3).into_wire_json(), json!(3));
    assert_eq!("a".to_owned().into_wire_json(), json!("a"));
    assert_eq!(2_i64.into_wire_json(), json!(2));
    assert_eq!(0.5_f64.into_wire_json(), json!(0.5));
    assert_eq!(true.into_wire_json(), json!(true));
    assert_eq!(().into_wire_json(), Value::Null);
    assert_eq!(None::<bool>.into_wire_json(), Value::Null);
    assert_eq!(Some(1_i64).into_wire_json(), json!(1));
    assert_eq!(vec![1_i64, 2].into_wire_json(), json!([1, 2]));
    assert_eq!(json_pointer(""), "");
    assert_eq!(json_pointer("a.0~/b"), "/a/0~0~1b");
  }

  #[test]
  fn wire_schemas_decode_with_pointers_and_encode() {
    let pair = WireSchema::with_fields(
      schema::struct_("name", schema::string::<()>(), "n", schema::i64::<()>()),
      &["name", "n"],
    );
    assert_eq!(
      pair.encode(("a".into(), 1)).unwrap(),
      json!({"name": "a", "n": 1})
    );
    let issues = pair.decode(&json!({"name": 1, "n": "x"})).unwrap_err();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].path, "/name");
    assert_eq!(pair.json_schema()["type"], "object");
    assert!(format!("{pair:?}").contains("WireSchema"));
    let text = WireSchema::new(schema::string::<()>());
    assert_eq!(text.clone().encode("x".into()).unwrap(), json!("x"));
    let raw = WireSchema::from_fns(|v: &Value| Ok(v.clone()), Ok, json!({}));
    assert_eq!(raw.decode(&json!(1)).unwrap(), json!(1));
    assert_eq!(raw.decode_value(json!(2)).unwrap(), json!(2));
    // An owned decode reports the same issues as a borrowed one.
    let owned = pair.decode_value(json!({"name": 1, "n": "x"})).unwrap_err();
    assert_eq!(owned, issues);
    assert_eq!(
      pair.decode_value(json!({"name": "a", "n": 2})).unwrap(),
      ("a".to_owned(), 2)
    );
  }

  #[test]
  fn unknown_values_move_into_json() {
    use id_effect::schema::serde_bridge::serde_json_from_unknown;
    let tree = Unknown::Object(
      [
        ("null".to_owned(), Unknown::Null),
        ("yes".to_owned(), Unknown::Bool(true)),
        ("half".to_owned(), Unknown::F64(0.5)),
        ("nan".to_owned(), Unknown::F64(f64::NAN)),
        ("text".to_owned(), Unknown::String("t".to_owned())),
        (
          "list".to_owned(),
          Unknown::Array(vec![Unknown::I64(1), Unknown::I64(-2)]),
        ),
      ]
      .into_iter()
      .collect(),
    );
    let expected = serde_json_from_unknown(&tree);
    let moved = tree.into_wire_json();
    assert_eq!(moved, expected);
    assert_eq!(
      moved,
      json!({"null": null, "yes": true, "half": 0.5, "nan": null, "text": "t", "list": [1, -2]})
    );
  }

  #[derive(id_effect::Schema)]
  struct Todo {
    title: String,
    done: bool,
  }

  #[test]
  fn wire_schema_of_a_derived_type() {
    let todo = WireSchema::<Todo>::of();
    let value = todo
      .encode(Todo {
        title: "milk".into(),
        done: false,
      })
      .unwrap();
    assert_eq!(value, json!({"title": "milk", "done": false}));
    let back = todo.decode(&value).unwrap();
    assert_eq!((back.title.as_str(), back.done), ("milk", false));
    assert_eq!(todo.json_schema()["type"], "object");
  }
}
