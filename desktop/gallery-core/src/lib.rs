//! Shared gallery types and DESIGN.md theme tokens.
//!
//! This crate must never depend on network or MTProto libraries. Connectors
//! live in separate binaries and talk over IPC only.

pub mod theme;

use serde::{Deserialize, Serialize};

/// Primary destinations shown in the navigation rail (DESIGN.md order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    Library,
    Saved,
    Downloads,
    Sources,
}

impl Destination {
    pub const ALL: [Destination; 4] = [
        Destination::Library,
        Destination::Saved,
        Destination::Downloads,
        Destination::Sources,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Destination::Library => "Library",
            Destination::Saved => "Saved",
            Destination::Downloads => "Downloads",
            Destination::Sources => "Sources",
        }
    }
}

/// Chunk size used by Android Lite / Source protocol 2 (128 KiB).
pub const CHUNK_BYTES: u32 = 131_072;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_match_design_order() {
        assert_eq!(
            Destination::ALL.map(Destination::label),
            ["Library", "Saved", "Downloads", "Sources"]
        );
    }
}
