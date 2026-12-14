//! Typed identities shared across the native SDK, the viewer and entry adapters.
//!
//! Every reference binds the session and project generation it was resolved in
//! (docs/development/CONTRACTS.md). An id alone never authorizes a write: [`Target`](crate::ops::Target)
//! and [`SelectionRef`](crate::refs::SelectionRef) carry the generation and revision they were
//! taken from, and the runtime refuses a stale reference instead of falling back to a name or a
//! list position.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! decimal_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl $name {
            pub const fn new(value: u64) -> Self { Self(value) }
            pub const fn get(self) -> u64 { self.0 }
        }

        impl From<u64> for $name {
            fn from(value: u64) -> Self { Self(value) }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) }
        }
    };
}

decimal_id!(
    /// A composition (project item) in one project generation.
    CompId
);
decimal_id!(
    /// A layer within one composition. Layer ids survive deletion of other layers: an id is never
    /// reassigned or resolved by list position.
    LayerId
);
decimal_id!(
    /// A property (leaf) uid within a layer's property tree.
    PropertyUid
);
decimal_id!(
    /// A project item (comp, footage, solid, folder…).
    ItemId
);
decimal_id!(
    /// A monotonically increasing project/session revision. Every published change bumps it once.
    Revision
);
decimal_id!(
    /// The generation of the project a session holds; replacing the project (open/new) bumps it,
    /// which invalidates every earlier reference even if ids collide.
    ProjectEpoch
);
decimal_id!(
    /// One prepared plan; plans are single-use and expire with the baseline they were made on.
    PlanId
);

/// A session identity. One open project is owned by exactly one session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A caller-chosen request identity: the deduplication key of one edit submission. A retry with
/// the same id and the same normalized intent returns the original receipt; a different intent
/// under the same id is a conflict.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub String);

impl RequestId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One step of a nested instance path: entering `comp` through `layer` (a precomp or an
/// Essential Property instance). The first step names the root composition; each further step
/// says which layer instance of the previous step's composition is entered, so editing one
/// instance can be told apart from editing a shared source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstanceStep {
    pub comp: CompId,
    pub layer: LayerId,
}

/// The chain of instances from the opened composition to the edited one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstancePath(pub Vec<InstanceStep>);

impl InstancePath {
    /// The path of an object in the root composition (no nesting).
    pub fn root(comp: CompId) -> Self {
        Self(vec![InstanceStep { comp, layer: LayerId::default() }])
    }
    pub fn is_root(&self) -> bool {
        self.0.len() <= 1
    }
    pub fn depth(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_through_json() {
        // Internal types serialize as numbers; `codec` provides the web boundary's decimal
        // strings (docs/development/CONTRACTS.md: internal types and wire encoding are separate).
        let id = LayerId::new(u64::MAX);
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(json, format!("{}", u64::MAX));
        let back: LayerId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, id);
    }

    #[test]
    fn instance_path_root_is_root() {
        assert!(InstancePath::root(CompId::new(1)).is_root());
        let nested = InstancePath(vec![
            InstanceStep { comp: CompId::new(1), layer: LayerId::default() },
            InstanceStep { comp: CompId::new(7), layer: LayerId::new(23) },
        ]);
        assert!(!nested.is_root());
        assert_eq!(nested.depth(), 2);
    }
}
