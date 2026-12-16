//! Per-PC viewport persistence (independent of phone sync).
//!
//! Android stores grid position under `viewports` with optional `desktop:` key
//! prefix (`DesktopNavigation`). The native PC gallery always uses the desktop
//! prefix so phone and PC never share scroll/search restoration.

use serde::{Deserialize, Serialize};

/// Prefix applied to every PC viewport `query_key` (Android `DesktopNavigation.PREFIX`).
pub const DESKTOP_PREFIX: &str = "desktop:";

/// Saved grid / list position for a query on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewport {
    pub query_key: String,
    pub channel: i64,
    pub id: i64,
    pub position: i64,
    pub top: i64,
    pub updated: i64,
}

/// Scope a filter/query key to this PC (never shares phone viewport rows).
pub fn desktop_key(query_key: &str) -> String {
    if query_key.starts_with(DESKTOP_PREFIX) {
        query_key.to_string()
    } else {
        format!("{DESKTOP_PREFIX}{query_key}")
    }
}

/// Build a stable query key for a destination + source + optional search stub.
pub fn query_key_for(source_key: &str, destination: &str, search: &str) -> String {
    let term = search.trim();
    if term.is_empty() {
        format!("{source_key}|{destination}")
    } else {
        format!("{source_key}|{destination}|q={term}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_key_is_idempotent() {
        assert_eq!(desktop_key("local|library"), "desktop:local|library");
        assert_eq!(
            desktop_key("desktop:local|library"),
            "desktop:local|library"
        );
    }
}
