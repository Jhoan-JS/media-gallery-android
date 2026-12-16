//! Local source identity stubs for the desktop shell.
//!
//! These mirror Android `UiSource` / `SourceId` keys used in the picker.
//! Connectors are not networked from this crate — binding arrives later via IPC.

use serde::{Deserialize, Serialize};

/// Source keys the PC gallery understands in the shell (Lite set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    /// Encrypted library of files imported on this PC (`local`).
    Local,
    /// Tato — connector process later (`tato`).
    Tato,
    /// Telegram — connector process later (`telegram`).
    Telegram,
}

impl SourceKind {
    /// Order shown in the source picker / Sources tab.
    pub const ALL: [SourceKind; 3] = [SourceKind::Tato, SourceKind::Telegram, SourceKind::Local];

    pub fn key(self) -> &'static str {
        match self {
            SourceKind::Local => "local",
            SourceKind::Tato => "tato",
            SourceKind::Telegram => "telegram",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Local => "On this device",
            SourceKind::Tato => "Tato",
            SourceKind::Telegram => "Telegram",
        }
    }

    /// Supporting line for picker / Sources rows (local to this PC; not phone sync).
    pub fn detail(self, selected: bool) -> &'static str {
        if selected {
            return "Current library";
        }
        match self {
            SourceKind::Local => "Import files into the encrypted vault on this PC",
            SourceKind::Tato => "Connect via connector-tato --mock / --serve (IPC only)",
            SourceKind::Telegram => "Set up via a separate connector — not connected yet",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "local" => Some(SourceKind::Local),
            "tato" => Some(SourceKind::Tato),
            "telegram" => Some(SourceKind::Telegram),
            _ => None,
        }
    }

    pub fn is_local(self) -> bool {
        matches!(self, SourceKind::Local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_keys_match_android_lite_set() {
        assert_eq!(SourceKind::Local.key(), "local");
        assert_eq!(SourceKind::Tato.key(), "tato");
        assert_eq!(SourceKind::Telegram.key(), "telegram");
        assert_eq!(SourceKind::parse("local"), Some(SourceKind::Local));
    }
}
