//! The surface coordinate system: where an event lands on the model-visible surface.
//!
//! `SurfaceKey`'s derived `Ord` is what makes the projection deterministic under
//! overlapped tool execution, and `SurfaceRange`'s whole-step shape is what makes an
//! illegal compaction cut unrepresentable.

use serde::{Deserialize, Serialize};

use crate::ids::StepId;

/// Ordering band within a step. Derived `Ord` follows declaration order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// Content that must appear before the assistant's turn (e.g. injected context).
    Prelude,
    /// The assistant's own output.
    Assistant,
    /// Tool results and other outcomes of the assistant's turn.
    Results,
}

impl Lane {
    /// Stable numeric form for the SQLite `lane` column: `Prelude`=0, `Assistant`=1,
    /// `Results`=2.
    pub fn as_u8(self) -> u8 {
        match self {
            Lane::Prelude => 0,
            Lane::Assistant => 1,
            Lane::Results => 2,
        }
    }

    /// Recovers a `Lane` from its stable numeric form, if `v` is a valid discriminant.
    pub fn from_u8(v: u8) -> Option<Lane> {
        match v {
            0 => Some(Lane::Prelude),
            1 => Some(Lane::Assistant),
            2 => Some(Lane::Results),
            _ => None,
        }
    }
}

/// Total order over the model-visible surface.
///
/// Derived `Ord`: `Preamble` < every `Node`; `Node`s compare by `(step, lane, slot)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKey {
    /// The system prompt / cache prefix. Unshadowable, appended at most once per log.
    Preamble,
    /// A coordinate within a step: `(step, lane, slot)`.
    Node {
        /// The step this node belongs to.
        step: StepId,
        /// The ordering band within the step.
        lane: Lane,
        /// Position within the lane, for multiple items in the same lane.
        slot: u16,
    },
}

impl SurfaceKey {
    /// Builds a `Node` key from its coordinates.
    pub fn node(step: StepId, lane: Lane, slot: u16) -> Self {
        SurfaceKey::Node { step, lane, slot }
    }

    /// The step this key belongs to, or `None` for `Preamble`.
    pub fn step(&self) -> Option<StepId> {
        match self {
            SurfaceKey::Preamble => None,
            SurfaceKey::Node { step, .. } => Some(*step),
        }
    }

    /// The lane this key belongs to, or `None` for `Preamble`.
    pub fn lane(&self) -> Option<Lane> {
        match self {
            SurfaceKey::Preamble => None,
            SurfaceKey::Node { lane, .. } => Some(*lane),
        }
    }

    /// The slot this key occupies, or `None` for `Preamble`.
    pub fn slot(&self) -> Option<u16> {
        match self {
            SurfaceKey::Preamble => None,
            SurfaceKey::Node { slot, .. } => Some(*slot),
        }
    }
}

/// An inclusive range of WHOLE STEPS — the only shape a compaction cut can take.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SurfaceRange {
    /// First step included in the range.
    pub from: StepId,
    /// Last step included in the range.
    pub through: StepId,
}

impl SurfaceRange {
    /// Builds a range from `from` through `through`, inclusive.
    ///
    /// Returns `None` if `from > through`.
    pub fn new(from: StepId, through: StepId) -> Option<Self> {
        if from > through {
            None
        } else {
            Some(Self { from, through })
        }
    }

    /// Whether `key` falls within this range.
    ///
    /// Always `false` for `SurfaceKey::Preamble` — the cache prefix is unshadowable.
    pub fn contains(&self, key: &SurfaceKey) -> bool {
        match key.step() {
            None => false,
            Some(step) => self.from <= step && step <= self.through,
        }
    }

    /// Whether this range shares at least one step with `other`.
    pub fn overlaps(&self, other: &SurfaceRange) -> bool {
        self.from <= other.through && other.from <= self.through
    }

    /// `true` when `self` covers every step `other` covers.
    pub fn covers(&self, other: &SurfaceRange) -> bool {
        self.from <= other.from && other.through <= self.through
    }
}

/// Where an event lands on the surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceOp {
    /// Adds a new node at a fresh coordinate.
    Append {
        /// The coordinate the new node occupies.
        at: SurfaceKey,
    },
    /// Replaces a whole-step range of prior nodes (compaction).
    Replace {
        /// The steps being replaced.
        range: SurfaceRange,
    },
    /// Marks a single prior node as superseded, without occupying a new coordinate.
    Supersede {
        /// The node being superseded.
        target: SurfaceKey,
    },
}

impl SurfaceOp {
    /// The coordinate the resulting node occupies.
    ///
    /// `Append{at} => at`;
    /// `Replace{range} => SurfaceKey::Node { step: range.from, lane: Lane::Prelude, slot: 0 }`;
    /// `Supersede{target} => target`.
    pub fn key(&self) -> SurfaceKey {
        match self {
            SurfaceOp::Append { at } => *at,
            SurfaceOp::Replace { range } => SurfaceKey::Node {
                step: range.from,
                lane: Lane::Prelude,
                slot: 0,
            },
            SurfaceOp::Supersede { target } => *target,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preamble_sorts_before_every_node() {
        let node = SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0);
        assert!(SurfaceKey::Preamble < node);
    }

    #[test]
    fn nodes_order_lexicographically() {
        let a = SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0);
        let b = SurfaceKey::node(StepId::new(0, 0), Lane::Assistant, 0);
        let c = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        let d = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1);
        let e = SurfaceKey::node(StepId::new(0, 1), Lane::Prelude, 0);

        // Scrambled hand-written order.
        let mut keys = vec![d, a, e, c, b];
        keys.sort();

        assert_eq!(keys, vec![a, b, c, d, e]);
    }

    #[test]
    fn range_never_contains_preamble() {
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(9, 9)).unwrap();
        assert!(!range.contains(&SurfaceKey::Preamble));
    }

    #[test]
    fn range_contains_all_lanes_of_boundary_steps() {
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap();

        assert!(range.contains(&SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0)));
        assert!(range.contains(&SurfaceKey::node(StepId::new(0, 0), Lane::Results, 7)));
        assert!(range.contains(&SurfaceKey::node(StepId::new(0, 2), Lane::Results, 0)));

        assert!(!range.contains(&SurfaceKey::node(StepId::new(0, 3), Lane::Prelude, 0)));
        assert!(!range.contains(&SurfaceKey::node(StepId::new(1, 0), Lane::Prelude, 0)));
    }

    #[test]
    fn range_new_rejects_inverted() {
        assert!(SurfaceRange::new(StepId::new(1, 0), StepId::new(0, 0)).is_none());
    }

    #[test]
    fn covers_and_overlaps() {
        let big = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 9)).unwrap();
        let small = SurfaceRange::new(StepId::new(0, 2), StepId::new(0, 4)).unwrap();
        assert!(big.covers(&small));
        assert!(big.overlaps(&small));

        let left = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let right = SurfaceRange::new(StepId::new(0, 2), StepId::new(0, 5)).unwrap();
        assert!(left.overlaps(&right));
        assert!(!left.covers(&right));
    }

    #[test]
    fn op_key_placement() {
        let k = SurfaceKey::node(StepId::new(0, 0), Lane::Assistant, 3);
        assert_eq!(SurfaceOp::Append { at: k }.key(), k);

        let range = SurfaceRange::new(StepId::new(0, 2), StepId::new(0, 5)).unwrap();
        assert_eq!(
            SurfaceOp::Replace { range }.key(),
            SurfaceKey::Node {
                step: StepId::new(0, 2),
                lane: Lane::Prelude,
                slot: 0,
            }
        );

        assert_eq!(SurfaceOp::Supersede { target: k }.key(), k);
    }
}
