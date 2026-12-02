//! `COPY … FROM STDIN` ([`PgSqlClient::copy_in`]): bulk loading from a [`Stream`] of rows.
//!
//! Rows are sent in PostgreSQL's text format, in batches of [`COPY_BATCH_ROWS`]. The stream is
//! pulled one batch at a time and the next batch is pulled only once the previous one has been
//! written to the connection, so a slow server slows the producer (pull backpressure) and at
//! most one batch is buffered.
//!
//! If the stream fails, a row has the wrong arity, or the effect is interrupted, the copy is
//! aborted (sqlx sends `CopyFail` when the copy handle is dropped unfinished) and no row of it
//! is committed.

use id_effect::{Effect, Stream, from_async};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgCopyIn, PgPoolCopyExt, Postgres};

use super::client::PgSqlClient;
use super::error::sqlx_error;
use crate::{SqlError, SqlValue};

/// Rows per `CopyData` batch sent by [`PgSqlClient::copy_in`].
pub const COPY_BATCH_ROWS: usize = 512;

type Copy = PgCopyIn<PoolConnection<Postgres>>;

impl PgSqlClient {
  /// Loads `rows` into `table` with `COPY table (columns…) FROM STDIN` and succeeds with the
  /// number of rows copied. Each row lists its values in `columns` order.
  ///
  /// The stream is pulled one batch ([`COPY_BATCH_ROWS`] rows) at a time, and the next batch only
  /// once the previous one is sent: the copy never buffers more than one batch, however fast
  /// `rows` produces. A failing stream, a row
  /// with the wrong number of values or an interruption aborts the copy; nothing is committed.
  ///
  /// `table` may be schema-qualified (`audit.events`); `table` and `columns` are quoted as
  /// identifiers. Values go in PostgreSQL's text form, so every [`SqlValue`] variant works,
  /// arrays and vectors included.
  ///
  /// # Errors
  ///
  /// [`SqlError::Unsupported`] for an empty column list, an invalid identifier or a row of the
  /// wrong arity; the stream's error; or the server's ([`SqlError::QueryFailed`] with its
  /// SQLSTATE, e.g. a constraint violation).
  pub fn copy_in(
    &self,
    table: &str,
    columns: &[&str],
    rows: Stream<Vec<SqlValue>, SqlError>,
  ) -> Effect<u64, SqlError> {
    let statement = match copy_statement(table, columns) {
      Ok(s) => s,
      Err(e) => return id_effect::fail(e),
    };
    let arity = columns.len();
    let pool = self.pool().clone();
    from_async(move || async move { pool.copy_in_raw(&statement).await.map_err(sqlx_error) })
      .flat_map(move |copy: Copy| {
        rows
          .grouped(COPY_BATCH_ROWS)
          .run_fold_effect(copy, move |mut copy, batch| {
            let data = match encode_batch(&batch, arity) {
              Ok(data) => data,
              Err(e) => return id_effect::fail(e),
            };
            from_async(move || async move {
              copy.send(data).await.map_err(sqlx_error)?;
              Ok(copy)
            })
          })
          .flat_map(|copy| {
            from_async(move || async move { copy.finish().await.map_err(sqlx_error) })
          })
      })
  }
}

/// `COPY "schema"."table" ("a", "b") FROM STDIN`.
fn copy_statement(table: &str, columns: &[&str]) -> Result<String, SqlError> {
  if columns.is_empty() {
    return Err(SqlError::Unsupported(
      "copy_in needs at least one column".to_owned(),
    ));
  }
  let table = table
    .split('.')
    .map(quote_ident)
    .collect::<Result<Vec<_>, _>>()?
    .join(".");
  let columns = columns
    .iter()
    .map(|c| quote_ident(c))
    .collect::<Result<Vec<_>, _>>()?
    .join(", ");
  Ok(format!("COPY {table} ({columns}) FROM STDIN"))
}

fn quote_ident(name: &str) -> Result<String, SqlError> {
  if name.is_empty() || name.contains('\0') {
    return Err(SqlError::Unsupported(format!(
      "`{name}` is not a valid identifier for copy_in"
    )));
  }
  Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// A batch of rows in COPY text format: tab-separated, `\N` for NULL, one line per row.
fn encode_batch(batch: &[Vec<SqlValue>], arity: usize) -> Result<Vec<u8>, SqlError> {
  let mut out = String::new();
  for row in batch {
    if row.len() != arity {
      return Err(SqlError::Unsupported(format!(
        "copy_in: a row has {} values for {arity} columns",
        row.len()
      )));
    }
    for (i, value) in row.iter().enumerate() {
      if i > 0 {
        out.push('\t');
      }
      match value {
        SqlValue::Null => out.push_str("\\N"),
        other => escape_into(&mut out, &copy_text(other)),
      }
    }
    out.push('\n');
  }
  Ok(out.into_bytes())
}

/// A non-NULL value's text form as PostgreSQL's input functions read it.
fn copy_text(value: &SqlValue) -> String {
  fn float(x: f64, text: String) -> String {
    match x {
      x if x.is_nan() => "NaN".to_owned(),
      x if x == f64::INFINITY => "Infinity".to_owned(),
      x if x == f64::NEG_INFINITY => "-Infinity".to_owned(),
      _ => text,
    }
  }
  match value {
    SqlValue::Bytes(b) => {
      let mut s = String::with_capacity(2 + b.len() * 2);
      s.push_str("\\x");
      for byte in b {
        s.push_str(&format!("{byte:02x}"));
      }
      s
    }
    SqlValue::F32(x) => float(f64::from(*x), x.to_string()),
    SqlValue::F64(x) => float(*x, x.to_string()),
    other => other.render(),
  }
}

/// COPY text escaping: backslash, and the delimiters (tab, newline, carriage return).
fn escape_into(out: &mut String, text: &str) {
  for c in text.chars() {
    match c {
      '\\' => out.push_str("\\\\"),
      '\t' => out.push_str("\\t"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      c => out.push(c),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::SqlArray;

  #[test]
  fn the_statement_quotes_identifiers() {
    assert_eq!(
      copy_statement("audit.events", &["id", "we\"ird"]).unwrap(),
      r#"COPY "audit"."events" ("id", "we""ird") FROM STDIN"#
    );
    assert!(copy_statement("t", &[]).is_err());
    assert!(copy_statement("", &["a"]).is_err());
  }

  #[test]
  fn rows_encode_in_copy_text_format() {
    let rows = vec![
      vec![
        SqlValue::I64(1),
        SqlValue::Text("tab\there\nnew \\ line".into()),
        SqlValue::Null,
      ],
      vec![
        SqlValue::Bytes(vec![0, 255]),
        SqlValue::F64(f64::NEG_INFINITY),
        SqlArray::of(["a b".to_owned()]).into(),
      ],
    ];
    let text = String::from_utf8(encode_batch(&rows, 3).unwrap()).unwrap();
    assert_eq!(
      text,
      "1\ttab\\there\\nnew \\\\ line\t\\N\n\\\\x00ff\t-Infinity\t{\"a b\"}\n"
    );
    assert!(encode_batch(&[vec![SqlValue::I64(1)]], 2).is_err());
  }

  #[test]
  fn vectors_and_nan() {
    assert_eq!(copy_text(&SqlValue::Vector(vec![1.0, 0.5])), "[1,0.5]");
    assert_eq!(copy_text(&SqlValue::F32(f32::NAN)), "NaN");
  }
}
