//! [`SqlValue`] ↔ PostgreSQL: binding parameters and decoding result rows.
//!
//! Decoding switches on each column's type once per result set and shares one
//! `Arc<[SqlColumn]>` among its rows. Columns of a type outside [`SqlType`] (inet, interval,
//! ranges, multi-dimensional arrays, arrays of enums, …) are an error naming the column and
//! suggesting a `::text` cast; enum columns decode as text. One-dimensional arrays of the
//! scalar types decode as [`SqlValue::Array`], and pgvector `vector` columns as
//! [`SqlValue::Vector`].
//!
//! Dates and times bind and decode through our own codecs for pg's binary form (microseconds /
//! days since 2000-01-01, see `datetime`) with checked arithmetic, so `±infinity`, values beyond
//! jiff's years ±9999 and values before pg's 4714 BC are [`SqlError::ValueOutOfRange`], never a
//! panic.

use std::sync::Arc;

use sqlx::decode::Decode;
use sqlx::encode::{Encode, IsNull};
use sqlx::error::BoxDynError;
use sqlx::postgres::types::Oid;
use sqlx::postgres::{PgArgumentBuffer, PgArguments, PgRow, PgTypeInfo, PgTypeKind, Postgres};
use sqlx::{Column as _, Row as _, TypeInfo as _, ValueRef as _};

use super::datetime::{PgDate, PgDateTime, PgTime, PgTimestamp};
use crate::{SqlArray, SqlColumn, SqlError, SqlRow, SqlType, SqlValue};

/// SQL NULL bound with the unspecified type (OID 0): the server infers it from the statement.
struct UntypedNull;

impl sqlx::Type<Postgres> for UntypedNull {
  fn type_info() -> PgTypeInfo {
    PgTypeInfo::with_oid(Oid(0))
  }
}

impl Encode<'_, Postgres> for UntypedNull {
  fn encode_by_ref(&self, _buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
    Ok(IsNull::Yes)
  }
}

pub(super) type PgQuery<'q> = sqlx::query::Query<'q, Postgres, PgArguments>;

/// `query` with `params` bound to `$1`, `$2`, … in order.
pub(super) fn bind_query<'q>(
  mut query: PgQuery<'q>,
  params: &[SqlValue],
) -> Result<PgQuery<'q>, SqlError> {
  for (i, param) in params.iter().enumerate() {
    let out_of_range = |message: String| SqlError::ValueOutOfRange {
      column: format!("${}", i + 1),
      message,
    };
    query = match param {
      SqlValue::Null => query.bind(UntypedNull),
      SqlValue::Bool(v) => query.bind(*v),
      SqlValue::I16(v) => query.bind(*v),
      SqlValue::I32(v) => query.bind(*v),
      SqlValue::I64(v) => query.bind(*v),
      SqlValue::F32(v) => query.bind(*v),
      SqlValue::F64(v) => query.bind(*v),
      SqlValue::Text(v) => query.bind(v.clone()),
      SqlValue::Bytes(v) => query.bind(v.clone()),
      SqlValue::Uuid(v) => query.bind(*v),
      SqlValue::Timestamp(v) => query.bind(PgTimestamp::checked(*v).map_err(out_of_range)?),
      SqlValue::DateTime(v) => query.bind(PgDateTime::checked(*v).map_err(out_of_range)?),
      SqlValue::Date(v) => query.bind(PgDate::checked(*v).map_err(out_of_range)?),
      SqlValue::Time(v) => query.bind(PgTime(*v)),
      SqlValue::Decimal(v) => query.bind(*v),
      SqlValue::Json(v) => query.bind(sqlx::types::Json(v.clone())),
      SqlValue::Array(a) => bind_array(query, a).map_err(out_of_range)?,
      SqlValue::Vector(v) => query.bind(PgVector(v.clone())),
    };
  }
  Ok(query)
}

/// The array's items as `Vec<Option<T>>`, `pick` converting each non-NULL one.
fn items_of<T>(
  a: &SqlArray,
  pick: impl Fn(&SqlValue) -> Option<Result<T, String>>,
) -> Result<Vec<Option<T>>, String> {
  a.items()
    .iter()
    .map(|v| match v {
      SqlValue::Null => Ok(None),
      other => pick(other)
        .unwrap_or_else(|| Err(format!("array item {other:?} is not a {:?}", a.element())))
        .map(Some),
    })
    .collect()
}

/// Binds `a` as a pg array of its element type (`INT4[]`, `TEXT[]`, …), NULL items included.
fn bind_array<'q>(query: PgQuery<'q>, a: &SqlArray) -> Result<PgQuery<'q>, String> {
  macro_rules! typed {
    ($variant:ident, |$x:ident| $conv:expr) => {
      query.bind(items_of(a, |v| match v {
        SqlValue::$variant($x) => Some($conv),
        _ => None,
      })?)
    };
  }
  Ok(match a.element() {
    SqlType::Bool => typed!(Bool, |x| Ok(*x)),
    SqlType::I16 => typed!(I16, |x| Ok(*x)),
    SqlType::I32 => typed!(I32, |x| Ok(*x)),
    SqlType::I64 => typed!(I64, |x| Ok(*x)),
    SqlType::F32 => typed!(F32, |x| Ok(*x)),
    SqlType::F64 => typed!(F64, |x| Ok(*x)),
    SqlType::Text => typed!(Text, |x| Ok(x.clone())),
    SqlType::Bytes => typed!(Bytes, |x| Ok(x.clone())),
    SqlType::Uuid => typed!(Uuid, |x| Ok(*x)),
    SqlType::Timestamp => typed!(Timestamp, |x| PgTimestamp::checked(*x)),
    SqlType::DateTime => typed!(DateTime, |x| PgDateTime::checked(*x)),
    SqlType::Date => typed!(Date, |x| PgDate::checked(*x)),
    SqlType::Time => typed!(Time, |x| Ok(PgTime(*x))),
    SqlType::Decimal => typed!(Decimal, |x| Ok(*x)),
    SqlType::Json => typed!(Json, |x| Ok(sqlx::types::Json(x.clone()))),
    other => return Err(format!("{other:?} cannot be an array element")),
  })
}

/// pgvector's `vector`. Binary form: dimensions (u16), an unused u16, then each component as a
/// big-endian f32. The type is resolved by name, so binding one without the extension fails
/// with `TypeNotFound`, which becomes [`SqlError::ExtensionMissing`].
struct PgVector(Vec<f32>);

impl sqlx::Type<Postgres> for PgVector {
  fn type_info() -> PgTypeInfo {
    PgTypeInfo::with_name("vector")
  }
}

impl Encode<'_, Postgres> for PgVector {
  fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
    let dim = u16::try_from(self.0.len())
      .map_err(|_| format!("a vector has at most {} dimensions", u16::MAX))?;
    buf.extend_from_slice(&dim.to_be_bytes());
    buf.extend_from_slice(&0_u16.to_be_bytes());
    for x in &self.0 {
      buf.extend_from_slice(&x.to_be_bytes());
    }
    Ok(IsNull::No)
  }
}

impl<'r> Decode<'r, Postgres> for PgVector {
  fn decode(value: sqlx::postgres::PgValueRef<'r>) -> Result<Self, BoxDynError> {
    match value.format() {
      sqlx::postgres::PgValueFormat::Binary => decode_vector(value.as_bytes()?).map(PgVector),
      sqlx::postgres::PgValueFormat::Text => parse_vector(value.as_str()?).map(PgVector),
    }
  }
}

fn decode_vector(bytes: &[u8]) -> Result<Vec<f32>, BoxDynError> {
  let header = bytes.get(..4).ok_or("vector shorter than its header")?;
  let dim = usize::from(u16::from_be_bytes([header[0], header[1]]));
  let body = &bytes[4..];
  if body.len() != dim * 4 {
    return Err(format!("vector of {dim} dimensions has {} data bytes", body.len()).into());
  }
  Ok(
    body
      .as_chunks::<4>()
      .0
      .iter()
      .map(|c| f32::from_be_bytes(*c))
      .collect(),
  )
}

fn parse_vector(text: &str) -> Result<Vec<f32>, BoxDynError> {
  let inner = text
    .trim()
    .strip_prefix('[')
    .and_then(|t| t.strip_suffix(']'))
    .ok_or_else(|| format!("`{text}` is not a vector"))?;
  if inner.trim().is_empty() {
    return Ok(Vec::new());
  }
  inner
    .split(',')
    .map(|x| x.trim().parse::<f32>().map_err(Into::into))
    .collect()
}

/// How a column's non-NULL values decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
  Bool,
  I16,
  I32,
  I64,
  Oid,
  F32,
  F64,
  Text,
  /// Text in a type sqlx's `String` does not declare (enums, citext).
  OtherText,
  Bytes,
  Uuid,
  Timestamp,
  DateTime,
  Date,
  Time,
  Decimal,
  Json,
  /// A one-dimensional array of this element type.
  Array(SqlType),
  /// pgvector's `vector`.
  Vector,
}

/// The element type of a pg array type name (`INT4[]` → `I32`).
fn array_element(name: &str) -> Option<SqlType> {
  // Built-in element types sqlx decodes as arrays (no enum or citext arrays).
  Some(match name.strip_suffix("[]")? {
    "BOOL" => SqlType::Bool,
    "INT2" => SqlType::I16,
    "INT4" => SqlType::I32,
    "INT8" => SqlType::I64,
    "FLOAT4" => SqlType::F32,
    "FLOAT8" => SqlType::F64,
    "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" => SqlType::Text,
    "BYTEA" => SqlType::Bytes,
    "UUID" => SqlType::Uuid,
    "TIMESTAMPTZ" => SqlType::Timestamp,
    "TIMESTAMP" => SqlType::DateTime,
    "DATE" => SqlType::Date,
    "TIME" => SqlType::Time,
    "NUMERIC" => SqlType::Decimal,
    "JSON" | "JSONB" => SqlType::Json,
    _ => return None,
  })
}

/// The decoding and portable type of a pg column type, or `None` when it has none.
fn kind_of(ty: &PgTypeInfo) -> Option<(Kind, SqlType)> {
  if let Some(element) = array_element(ty.name()) {
    return Some((Kind::Array(element), SqlType::Array));
  }
  Some(match ty.name() {
    "vector" => (Kind::Vector, SqlType::Vector),
    "BOOL" => (Kind::Bool, SqlType::Bool),
    "INT2" => (Kind::I16, SqlType::I16),
    "INT4" => (Kind::I32, SqlType::I32),
    "INT8" => (Kind::I64, SqlType::I64),
    "OID" => (Kind::Oid, SqlType::I64),
    "FLOAT4" => (Kind::F32, SqlType::F32),
    "FLOAT8" => (Kind::F64, SqlType::F64),
    "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "UNKNOWN" => (Kind::Text, SqlType::Text),
    "BYTEA" => (Kind::Bytes, SqlType::Bytes),
    "UUID" => (Kind::Uuid, SqlType::Uuid),
    "TIMESTAMPTZ" => (Kind::Timestamp, SqlType::Timestamp),
    "TIMESTAMP" => (Kind::DateTime, SqlType::DateTime),
    "DATE" => (Kind::Date, SqlType::Date),
    "TIME" => (Kind::Time, SqlType::Time),
    "NUMERIC" => (Kind::Decimal, SqlType::Decimal),
    "JSON" | "JSONB" => (Kind::Json, SqlType::Json),
    name if name.eq_ignore_ascii_case("citext") => (Kind::OtherText, SqlType::Text),
    // Result columns carry resolved types (`kind` is only defined for those, i.e. with an OID).
    _ if ty.oid().is_some() && matches!(ty.kind(), PgTypeKind::Enum(_)) => {
      (Kind::OtherText, SqlType::Text)
    }
    _ => return None,
  })
}

/// Decodes a result set: one shared column list, then every row.
pub(super) fn decode_rows(rows: &[PgRow]) -> Result<Vec<SqlRow>, SqlError> {
  let Some(first) = rows.first() else {
    return Ok(Vec::new());
  };
  let mut kinds = Vec::with_capacity(first.len());
  let mut columns = Vec::with_capacity(first.len());
  for column in first.columns() {
    let (name, ty) = (column.name(), column.type_info());
    let Some((kind, sql_type)) = kind_of(ty) else {
      return Err(SqlError::Unsupported(format!(
        "column `{name}` has type {}; cast it (`{name}::text`)",
        ty.name()
      )));
    };
    kinds.push(kind);
    columns.push(SqlColumn::new(name, sql_type).with_db_type(ty.name()));
  }
  let columns: Arc<[SqlColumn]> = columns.into();
  rows
    .iter()
    .map(|row| {
      let values = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
          decode(row, i, *kind).map_err(|message| SqlError::ValueOutOfRange {
            column: columns[i].name().to_owned(),
            message,
          })
        })
        .collect::<Result<Vec<_>, _>>()?;
      SqlRow::from_parts(Arc::clone(&columns), values)
    })
    .collect()
}

/// Column `i` (not NULL) through `T`'s own `Decode` (the date-time codecs).
fn decode_as<T: for<'r> Decode<'r, Postgres>>(row: &PgRow, i: usize) -> Result<T, String> {
  T::decode(row.try_get_raw(i).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn decode(row: &PgRow, i: usize, kind: Kind) -> Result<SqlValue, String> {
  let err = |e: sqlx::Error| e.to_string();
  if row.try_get_raw(i).map_err(err)?.is_null() {
    return Ok(SqlValue::Null);
  }
  Ok(match kind {
    Kind::Bool => SqlValue::Bool(row.try_get(i).map_err(err)?),
    Kind::I16 => SqlValue::I16(row.try_get(i).map_err(err)?),
    Kind::I32 => SqlValue::I32(row.try_get(i).map_err(err)?),
    Kind::I64 => SqlValue::I64(row.try_get(i).map_err(err)?),
    Kind::Oid => SqlValue::I64(i64::from(row.try_get::<Oid, _>(i).map_err(err)?.0)),
    Kind::F32 => SqlValue::F32(row.try_get(i).map_err(err)?),
    Kind::F64 => SqlValue::F64(row.try_get(i).map_err(err)?),
    Kind::Text => SqlValue::Text(row.try_get(i).map_err(err)?),
    Kind::OtherText => SqlValue::Text(row.try_get_unchecked(i).map_err(err)?),
    Kind::Bytes => SqlValue::Bytes(row.try_get(i).map_err(err)?),
    Kind::Uuid => SqlValue::Uuid(row.try_get(i).map_err(err)?),
    Kind::Timestamp => SqlValue::Timestamp(decode_as::<PgTimestamp>(row, i)?.0),
    Kind::DateTime => SqlValue::DateTime(decode_as::<PgDateTime>(row, i)?.0),
    Kind::Date => SqlValue::Date(decode_as::<PgDate>(row, i)?.0),
    Kind::Time => SqlValue::Time(decode_as::<PgTime>(row, i)?.0),
    Kind::Decimal => SqlValue::Decimal(row.try_get(i).map_err(err)?),
    Kind::Json => SqlValue::Json(row.try_get(i).map_err(err)?),
    Kind::Array(element) => SqlValue::Array(decode_array(row, i, element)?),
    Kind::Vector => SqlValue::Vector(decode_as::<PgVector>(row, i)?.0),
  })
}

/// Column `i` (not NULL), a one-dimensional array of `element` items.
fn decode_array(row: &PgRow, i: usize, element: SqlType) -> Result<SqlArray, String> {
  fn items<T>(row: &PgRow, i: usize, wrap: impl Fn(T) -> SqlValue) -> Result<Vec<SqlValue>, String>
  where
    Vec<Option<T>>: for<'r> Decode<'r, Postgres> + sqlx::Type<Postgres>,
  {
    // The column's array type was matched by name; decode without sqlx's compatibility check,
    // which does not know every alias (`VARCHAR[]` as text items).
    let values: Vec<Option<T>> = row.try_get_unchecked(i).map_err(|e| e.to_string())?;
    Ok(
      values
        .into_iter()
        .map(|v| v.map_or(SqlValue::Null, &wrap))
        .collect(),
    )
  }
  let items = match element {
    SqlType::Bool => items::<bool>(row, i, SqlValue::Bool)?,
    SqlType::I16 => items::<i16>(row, i, SqlValue::I16)?,
    SqlType::I32 => items::<i32>(row, i, SqlValue::I32)?,
    SqlType::I64 => items::<i64>(row, i, SqlValue::I64)?,
    SqlType::F32 => items::<f32>(row, i, SqlValue::F32)?,
    SqlType::F64 => items::<f64>(row, i, SqlValue::F64)?,
    SqlType::Text => items::<String>(row, i, SqlValue::Text)?,
    SqlType::Bytes => items::<Vec<u8>>(row, i, SqlValue::Bytes)?,
    SqlType::Uuid => items::<uuid::Uuid>(row, i, SqlValue::Uuid)?,
    SqlType::Timestamp => items::<PgTimestamp>(row, i, |t| SqlValue::Timestamp(t.0))?,
    SqlType::DateTime => items::<PgDateTime>(row, i, |t| SqlValue::DateTime(t.0))?,
    SqlType::Date => items::<PgDate>(row, i, |t| SqlValue::Date(t.0))?,
    SqlType::Time => items::<PgTime>(row, i, |t| SqlValue::Time(t.0))?,
    SqlType::Decimal => items::<rust_decimal::Decimal>(row, i, SqlValue::Decimal)?,
    SqlType::Json => {
      items::<sqlx::types::Json<serde_json::Value>>(row, i, |j| SqlValue::Json(j.0))?
    }
    other => return Err(format!("arrays of {other:?} are not decoded")),
  };
  SqlArray::new(element, items).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn type_names_map_to_kinds() {
    for (name, sql_type) in [
      ("INT8", SqlType::I64),
      ("OID", SqlType::I64),
      ("VARCHAR", SqlType::Text),
      ("JSONB", SqlType::Json),
      ("TIMESTAMP", SqlType::DateTime),
      ("TIMESTAMPTZ", SqlType::Timestamp),
    ] {
      let ty = PgTypeInfo::with_name(name);
      assert_eq!(kind_of(&ty).map(|k| k.1), Some(sql_type), "{name}");
    }
    assert_eq!(kind_of(&PgTypeInfo::with_name("INET")), None);
  }

  #[test]
  fn every_supported_type_name_has_its_kind() {
    for (name, kind, sql_type) in [
      ("BOOL", Kind::Bool, SqlType::Bool),
      ("INT2", Kind::I16, SqlType::I16),
      ("INT4", Kind::I32, SqlType::I32),
      ("INT8", Kind::I64, SqlType::I64),
      ("OID", Kind::Oid, SqlType::I64),
      ("FLOAT4", Kind::F32, SqlType::F32),
      ("FLOAT8", Kind::F64, SqlType::F64),
      ("TEXT", Kind::Text, SqlType::Text),
      ("VARCHAR", Kind::Text, SqlType::Text),
      ("BPCHAR", Kind::Text, SqlType::Text),
      ("NAME", Kind::Text, SqlType::Text),
      ("UNKNOWN", Kind::Text, SqlType::Text),
      ("BYTEA", Kind::Bytes, SqlType::Bytes),
      ("UUID", Kind::Uuid, SqlType::Uuid),
      ("TIMESTAMPTZ", Kind::Timestamp, SqlType::Timestamp),
      ("TIMESTAMP", Kind::DateTime, SqlType::DateTime),
      ("DATE", Kind::Date, SqlType::Date),
      ("TIME", Kind::Time, SqlType::Time),
      ("NUMERIC", Kind::Decimal, SqlType::Decimal),
      ("JSON", Kind::Json, SqlType::Json),
      ("JSONB", Kind::Json, SqlType::Json),
      ("citext", Kind::OtherText, SqlType::Text),
      ("CITEXT", Kind::OtherText, SqlType::Text),
    ] {
      let ty = PgTypeInfo::with_name(name);
      assert_eq!(kind_of(&ty), Some((kind, sql_type)), "{name}");
    }
    // Unresolved (declared by name, no OID) and unsupported types have no kind.
    for name in ["INTERVAL", "INTERVAL[]", "my_enum"] {
      assert_eq!(kind_of(&PgTypeInfo::with_name(name)), None, "{name}");
    }
  }

  #[test]
  fn untyped_null_binds_as_null_with_oid_zero() {
    assert_eq!(
      <UntypedNull as sqlx::Type<Postgres>>::type_info(),
      PgTypeInfo::with_oid(Oid(0))
    );
    let mut buf = PgArgumentBuffer::default();
    assert!(matches!(
      UntypedNull.encode_by_ref(&mut buf),
      Ok(IsNull::Yes)
    ));
    assert!(buf.is_empty());
  }

  #[test]
  fn bind_query_binds_every_variant() {
    let params = vec![
      SqlValue::Null,
      SqlValue::Bool(true),
      SqlValue::I16(-2),
      SqlValue::I32(3),
      SqlValue::I64(4),
      SqlValue::F32(1.5),
      SqlValue::F64(2.25),
      SqlValue::Text("t".into()),
      SqlValue::Bytes(vec![1, 2]),
      SqlValue::Uuid(uuid::Uuid::nil()),
      SqlValue::Timestamp(jiff::Timestamp::UNIX_EPOCH),
      SqlValue::DateTime(jiff::civil::date(2024, 2, 29).at(13, 4, 5, 0)),
      SqlValue::Date(jiff::civil::date(2024, 2, 29)),
      SqlValue::Time(jiff::civil::time(13, 4, 5, 6_000)),
      SqlValue::Decimal(rust_decimal::Decimal::new(12345, 2)),
      SqlValue::Json(serde_json::json!({"a": [1, null]})),
    ];
    assert!(bind_query(sqlx::query("SELECT 1"), &params).is_ok());
    assert!(bind_query(sqlx::query("SELECT 1"), &[]).is_ok());
  }

  #[test]
  fn bind_query_rejects_dates_before_pg_earliest_naming_the_parameter() {
    let early = jiff::civil::date(-9999, 1, 1);
    for bad in [
      SqlValue::Timestamp(jiff::Timestamp::MIN),
      SqlValue::DateTime(early.at(0, 0, 0, 0)),
      SqlValue::Date(early),
    ] {
      let params = [SqlValue::I32(1), SqlValue::Null, bad.clone()];
      match bind_query(sqlx::query("SELECT $1, $2, $3"), &params) {
        Err(SqlError::ValueOutOfRange { column, message }) => {
          assert_eq!(column, "$3", "{bad:?}");
          assert!(message.contains("4714"), "{bad:?}: {message}");
        }
        Err(e) => panic!("{bad:?}: unexpected error {e:?}"),
        Ok(_) => panic!("{bad:?}: bound"),
      }
    }
  }

  #[test]
  fn an_empty_result_set_decodes_to_no_rows() {
    assert_eq!(decode_rows(&[]).map(|rows| rows.len()), Ok(0));
  }
}
