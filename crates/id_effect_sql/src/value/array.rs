//! Arrays ([`SqlArray`], pg `INT4[]`, `TEXT[]`, …) and pgvector embeddings ([`Vector`]).
//!
//! An array carries its element type, so an empty array still binds with a type: PostgreSQL
//! checks a binary array's element type against the column's, and cannot infer it from `{}`.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::{FromSqlValue, SqlType, SqlValue, ToSqlValue, ValueError};

/// A one-dimensional SQL array: an element type, and items that are values of that type or
/// [`SqlValue::Null`]. Nested arrays and vectors are not elements.
///
/// ```rust
/// use id_effect_sql::{FromSqlValue, SqlArray, SqlType, SqlValue, ToSqlValue};
///
/// let tags = SqlArray::of(["a".to_owned(), "b".to_owned()]);
/// assert_eq!(tags.element(), SqlType::Text);
/// let value = tags.to_sql_value();
/// assert_eq!(value.sql_type(), SqlType::Array);
/// assert_eq!(SqlArray::from_sql_value(&value).unwrap().decode::<String>().unwrap(), ["a", "b"]);
///
/// // An item of another type is refused.
/// assert!(SqlArray::new(SqlType::I32, vec![SqlValue::Text("x".into())]).is_err());
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct SqlArray {
  element: SqlType,
  items: Vec<SqlValue>,
}

impl SqlArray {
  /// An array of `element` items. Fails with [`ValueError::Mismatch`] when an item is neither
  /// `element` nor NULL, and with [`ValueError::Invalid`] when `element` cannot be an array
  /// element (`Null`, `Array`, `Vector`).
  pub fn new(element: SqlType, items: Vec<SqlValue>) -> Result<Self, ValueError> {
    if matches!(element, SqlType::Null | SqlType::Array | SqlType::Vector) {
      return Err(ValueError::Invalid(format!(
        "{element:?} cannot be an array element type"
      )));
    }
    if let Some(bad) = items
      .iter()
      .find(|v| !v.is_null() && v.sql_type() != element)
    {
      return Err(ValueError::Mismatch {
        expected: element,
        found: bad.sql_type(),
      });
    }
    Ok(Self { element, items })
  }

  /// The array of `items`, typed by `T` (so an empty array is typed too).
  pub fn of<T: SqlElement>(items: impl IntoIterator<Item = T>) -> Self {
    Self {
      element: T::SQL_TYPE,
      items: items.into_iter().map(|v| v.to_sql_value()).collect(),
    }
  }

  /// The element type.
  pub fn element(&self) -> SqlType {
    self.element
  }

  /// The items, in order.
  pub fn items(&self) -> &[SqlValue] {
    &self.items
  }

  /// The items, in order.
  pub fn into_items(self) -> Vec<SqlValue> {
    self.items
  }

  /// Every item decoded as `T` (`Option<T>` for an array with NULLs).
  pub fn decode<T: FromSqlValue>(&self) -> Result<Vec<T>, ValueError> {
    self.items.iter().map(T::from_sql_value).collect()
  }

  /// pg's text form: `{1,2,NULL}`, `{"a b","c\"d"}`.
  pub(crate) fn render(&self) -> String {
    let items: Vec<String> = self
      .items
      .iter()
      .map(|v| match v {
        SqlValue::Null => "NULL".to_owned(),
        other => {
          let text = other.render();
          let plain = !text.is_empty()
            && !text.eq_ignore_ascii_case("null")
            && !text
              .chars()
              .any(|c| matches!(c, '{' | '}' | ',' | '"' | '\\') || c.is_whitespace());
          if plain {
            text
          } else {
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
          }
        }
      })
      .collect();
    format!("{{{}}}", items.join(","))
  }
}

impl From<SqlArray> for SqlValue {
  fn from(a: SqlArray) -> Self {
    SqlValue::Array(a)
  }
}

impl ToSqlValue for SqlArray {
  fn to_sql_value(&self) -> SqlValue {
    SqlValue::Array(self.clone())
  }
}

impl FromSqlValue for SqlArray {
  fn from_sql_value(value: &SqlValue) -> Result<Self, ValueError> {
    match value {
      SqlValue::Array(a) => Ok(a.clone()),
      other => Err(ValueError::Mismatch {
        expected: SqlType::Array,
        found: other.sql_type(),
      }),
    }
  }
}

/// A Rust type that can be an [`SqlArray`] element: its values encode to one fixed [`SqlType`].
pub trait SqlElement: ToSqlValue {
  /// The element type of its values.
  const SQL_TYPE: SqlType;
}

macro_rules! elements {
  ($($ty:ty => $t:ident),* $(,)?) => {$(
    impl SqlElement for $ty {
      const SQL_TYPE: SqlType = SqlType::$t;
    }
  )*};
}

elements!(
  bool => Bool,
  i16 => I16,
  i32 => I32,
  i64 => I64,
  f32 => F32,
  f64 => F64,
  String => Text,
  Vec<u8> => Bytes,
  Uuid => Uuid,
  Timestamp => Timestamp,
  DateTime => DateTime,
  Date => Date,
  Time => Time,
  Decimal => Decimal,
  serde_json::Value => Json,
);

impl<T: SqlElement> SqlElement for Option<T> {
  const SQL_TYPE: SqlType = T::SQL_TYPE;
}

/// A pgvector `vector`: a single-precision embedding ([`SqlValue::Vector`]).
///
/// Binding or reading one needs the `vector` extension in the database; without it the
/// statement fails with [`SqlError::ExtensionMissing`](crate::SqlError::ExtensionMissing).
///
/// ```rust
/// use id_effect_sql::{FromSqlValue, SqlValue, ToSqlValue, Vector};
///
/// let v = Vector(vec![0.5, -1.0]);
/// assert_eq!(v.to_sql_value(), SqlValue::Vector(vec![0.5, -1.0]));
/// assert_eq!(Vector::from_sql_value(&SqlValue::Vector(vec![2.0])).unwrap(), Vector(vec![2.0]));
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vector(pub Vec<f32>);

impl From<Vector> for SqlValue {
  fn from(v: Vector) -> Self {
    SqlValue::Vector(v.0)
  }
}

impl ToSqlValue for Vector {
  fn to_sql_value(&self) -> SqlValue {
    SqlValue::Vector(self.0.clone())
  }
}

impl FromSqlValue for Vector {
  fn from_sql_value(value: &SqlValue) -> Result<Self, ValueError> {
    match value {
      SqlValue::Vector(v) => Ok(Vector(v.clone())),
      other => Err(ValueError::Mismatch {
        expected: SqlType::Vector,
        found: other.sql_type(),
      }),
    }
  }
}

/// pgvector's text form: `[1,2.5,-3]`.
pub(crate) fn render_vector(v: &[f32]) -> String {
  let items: Vec<String> = v.iter().map(f32::to_string).collect();
  format!("[{}]", items.join(","))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn typed_arrays_carry_their_element_type_even_when_empty() {
    let empty = SqlArray::of(Vec::<i64>::new());
    assert_eq!(empty.element(), SqlType::I64);
    assert!(empty.items().is_empty());
    let with_nulls = SqlArray::of([Some(1_i32), None]);
    assert_eq!(with_nulls.element(), SqlType::I32);
    assert_eq!(with_nulls.items(), [SqlValue::I32(1), SqlValue::Null]);
    assert_eq!(with_nulls.decode::<Option<i32>>().unwrap(), [Some(1), None]);
  }

  #[test]
  fn new_checks_items_and_element_types() {
    assert!(SqlArray::new(SqlType::Text, vec![SqlValue::Null, "a".into()]).is_ok());
    assert_eq!(
      SqlArray::new(SqlType::I32, vec![SqlValue::I64(1)]),
      Err(ValueError::Mismatch {
        expected: SqlType::I32,
        found: SqlType::I64
      })
    );
    for bad in [SqlType::Null, SqlType::Array, SqlType::Vector] {
      assert!(matches!(
        SqlArray::new(bad, vec![]),
        Err(ValueError::Invalid(_))
      ));
    }
  }

  #[test]
  fn text_forms() {
    let a = SqlArray::of([
      "plain".to_owned(),
      "a b".to_owned(),
      "q\"uote".to_owned(),
      "NULL".to_owned(),
      String::new(),
    ]);
    assert_eq!(a.render(), r#"{plain,"a b","q\"uote","NULL",""}"#);
    assert_eq!(SqlArray::of([Some(1_i64), None]).render(), "{1,NULL}");
    assert_eq!(render_vector(&[1.0, 2.5, -3.0]), "[1,2.5,-3]");
  }

  #[test]
  fn conversions() {
    let v = SqlArray::of([true]).to_sql_value();
    assert_eq!(
      SqlArray::from_sql_value(&v)
        .unwrap()
        .decode::<bool>()
        .unwrap(),
      [true]
    );
    assert!(SqlArray::from_sql_value(&SqlValue::I32(1)).is_err());
    assert!(Vector::from_sql_value(&SqlValue::I32(1)).is_err());
    assert_eq!(
      SqlValue::from(Vector(vec![1.0])),
      SqlValue::Vector(vec![1.0])
    );
  }
}
