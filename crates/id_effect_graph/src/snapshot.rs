//! Snapshots of the graph: every transaction up to a log position, so a restart reads one
//! snapshot and the log's tail (crash-only, ADR 0022 §4). A snapshot is a cache: deleting it
//! changes how much is read on open, never what the graph holds.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use id_effect::{Effect, fail, succeed, suspend};
use id_effect_events::{EventStoreError, Snapshot, SnapshotStore};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::model::Tx;

/// The state a graph snapshot holds: its transactions in log order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphSnapshot {
  /// Transactions `1..=version`, in position order.
  pub txs: Vec<Tx>,
}

/// A [`SnapshotStore`] in one JSON file (the file journal's companion). Saving writes a new file
/// and renames it over the old one, so a crash leaves the previous snapshot. One writer process.
pub struct FileSnapshotStore<S> {
  path: PathBuf,
  _state: PhantomData<fn() -> S>,
}

impl<S> Clone for FileSnapshotStore<S> {
  fn clone(&self) -> Self {
    Self {
      path: self.path.clone(),
      _state: PhantomData,
    }
  }
}

#[derive(Serialize, Deserialize)]
#[serde(bound = "S: Serialize + DeserializeOwned")]
struct Stored<S> {
  version: u64,
  state: S,
}

fn io(e: impl std::fmt::Display) -> EventStoreError {
  EventStoreError::Io(e.to_string())
}

fn attempt<A: Send + 'static>(
  f: impl FnOnce() -> Result<A, EventStoreError> + Send + 'static,
) -> Effect<A, EventStoreError> {
  suspend(move || match f() {
    Ok(a) => succeed(a),
    Err(e) => fail(e),
  })
}

impl<S: Serialize + DeserializeOwned> FileSnapshotStore<S> {
  /// Snapshots in the file at `path` (created on the first save).
  pub fn new(path: impl AsRef<Path>) -> Self {
    Self {
      path: path.as_ref().to_path_buf(),
      _state: PhantomData,
    }
  }

  fn read(path: &Path) -> Result<BTreeMap<String, Stored<S>>, EventStoreError> {
    match std::fs::read(path) {
      Ok(bytes) => {
        serde_json::from_slice(&bytes).map_err(|e| EventStoreError::Serde(e.to_string()))
      }
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
      Err(e) => Err(io(e)),
    }
  }
}

impl<S> SnapshotStore<S> for FileSnapshotStore<S>
where
  S: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
{
  fn save(&self, snapshot: &Snapshot<S>) -> Effect<(), EventStoreError> {
    let (path, snapshot) = (self.path.clone(), snapshot.clone());
    attempt(move || {
      let mut all = Self::read(&path)?;
      if all
        .get(&snapshot.stream_id)
        .is_some_and(|s| s.version >= snapshot.version)
      {
        return Ok(());
      }
      all.insert(
        snapshot.stream_id,
        Stored {
          version: snapshot.version,
          state: snapshot.state,
        },
      );
      let bytes = serde_json::to_vec(&all).map_err(|e| EventStoreError::Serde(e.to_string()))?;
      if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
      }
      let tmp = path.with_extension("tmp");
      std::fs::write(&tmp, bytes).map_err(io)?;
      std::fs::rename(&tmp, &path).map_err(io)
    })
  }

  fn load(&self, stream_id: &str) -> Effect<Option<Snapshot<S>>, EventStoreError> {
    let (path, stream_id) = (self.path.clone(), stream_id.to_owned());
    attempt(move || {
      let mut all = Self::read(&path)?;
      Ok(all.remove(&stream_id).map(|s| Snapshot {
        stream_id,
        version: s.version,
        state: s.state,
      }))
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn run<A: Send + 'static>(eff: Effect<A, EventStoreError>) -> Result<A, EventStoreError> {
    match id_effect::testing::run_test(eff) {
      id_effect::Exit::Success(a) => Ok(a),
      id_effect::Exit::Failure(id_effect::Cause::Fail(e)) => Err(e),
      _ => panic!("the effect died or was interrupted"),
    }
  }

  #[test]
  fn saves_newer_snapshots_and_ignores_older_ones() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSnapshotStore::<Vec<u32>>::new(dir.path().join("nested/snap.json"));
    assert_eq!(run(store.load("g")).unwrap(), None);
    let snap = |version, state| Snapshot {
      stream_id: "g".to_owned(),
      version,
      state,
    };
    run(store.save(&snap(2, vec![1, 2]))).unwrap();
    run(store.clone().save(&snap(1, vec![9]))).unwrap();
    assert_eq!(run(store.load("g")).unwrap(), Some(snap(2, vec![1, 2])));
    run(store.save(&snap(3, vec![1, 2, 3]))).unwrap();
    assert_eq!(run(store.load("g")).unwrap().map(|s| s.version), Some(3));
    assert_eq!(run(store.load("other")).unwrap(), None);
  }

  #[test]
  fn unreadable_files_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snap.json");
    std::fs::write(&path, "not json").unwrap();
    let store = FileSnapshotStore::<u8>::new(&path);
    assert!(matches!(
      run(store.load("g")),
      Err(EventStoreError::Serde(_))
    ));
    let dir_as_file = FileSnapshotStore::<u8>::new(dir.path());
    assert!(matches!(
      run(dir_as_file.load("g")),
      Err(EventStoreError::Io(_))
    ));
  }
}
