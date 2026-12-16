//! AuthKey discovery for the connector process only.
//!
//! Gallery must never read these paths. Load order matches tatotalk-cli:
//! 1. `$TATOTALK_HOME/authkey.bin` (or `$POTATO_CLI_HOME`)
//! 2. Platform data dir (`%APPDATA%\tatotalk-cli` / `~/.local/share/tatotalk-cli`)
//! 3. Windows lab fallback `%LOCALAPPDATA%\tatotalk-lab\authkey.bin`
//!
//! Extract on Windows while desktop is signed in:
//! `python scripts/extract-authkey.py --save` (from the tatotalk-cli tree).

use std::path::PathBuf;
use tatotalk_cli::config;

/// Candidate paths the embedded CLI will try (for logging / docs — no key bytes).
pub fn candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = config::data_dir() {
        paths.push(dir.join("authkey.bin"));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let lab = PathBuf::from(local)
            .join("tatotalk-lab")
            .join("authkey.bin");
        if !paths.iter().any(|p| p == &lab) {
            paths.push(lab);
        }
    }
    paths
}

/// True when a 256-byte `authkey.bin` exists on a candidate path.
pub fn authkey_present() -> bool {
    for path in candidate_paths() {
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() == 256 {
                return true;
            }
        }
    }
    false
}

/// Human-readable summary of where the connector looks (never prints key material).
pub fn describe_search() -> String {
    let listed = candidate_paths()
        .into_iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    if listed.is_empty() {
        "no data directory resolved — set TATOTALK_HOME to a folder containing authkey.bin"
            .to_string()
    } else {
        format!("checked: {}", listed.join("; "))
    }
}
