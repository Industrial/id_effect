//! Read scopes: which spaces a reader sees (ADR 0022 §3, R7).
//!
//! A [`Scope`] is what a remote reader's authority names: listed spaces and every space of
//! listed owners. Every writer's schema space is always in scope, because the schema constrains
//! what anyone may write and holds no facts. A query or watch run in a scope sees nothing else:
//! statements outside it do not match, in a positive atom or under `not`. When channel
//! capabilities (ADR 0019) land, a capability names the scope; until then the server's
//! `SpaceAccess` derives it from the caller's principal.

use std::collections::BTreeSet;

use crate::id::WriterId;
use crate::model::SpaceId;

/// The spaces a reader may see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
  spaces: BTreeSet<SpaceId>,
  owners: BTreeSet<WriterId>,
}

impl Scope {
  /// Only the schema spaces.
  pub fn new() -> Self {
    Self::default()
  }

  /// Every space of `owner`.
  #[must_use]
  pub fn owner(mut self, owner: WriterId) -> Self {
    self.owners.insert(owner);
    self
  }

  /// The space `space`.
  #[must_use]
  pub fn space(mut self, space: SpaceId) -> Self {
    self.spaces.insert(space);
    self
  }

  /// Whether `space` is in scope.
  pub fn contains(&self, space: &SpaceId) -> bool {
    space.is_schema() || self.owners.contains(space.owner()) || self.spaces.contains(space)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sp(owner: &str, name: &str) -> SpaceId {
    SpaceId::new(WriterId::new(owner).unwrap(), name).unwrap()
  }

  #[test]
  fn scopes_hold_owners_spaces_and_every_schema() {
    let s = Scope::new()
      .owner(WriterId::new("a").unwrap())
      .space(sp("b", "shared"));
    assert!(s.contains(&sp("a", "anything")));
    assert!(s.contains(&sp("b", "shared")));
    assert!(!s.contains(&sp("b", "private")));
    assert!(s.contains(&SpaceId::schema(WriterId::new("c").unwrap())));
    assert!(!Scope::new().contains(&sp("a", "x")));
  }
}
