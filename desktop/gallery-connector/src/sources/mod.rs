//! Networked source plugins hosted by `gallery-connector`.
//!
//! One binary / one IPC surface; each source is a module here. Gallery never
//! links these — it only speaks framed IPC.
//!
//! | Source | Status |
//! | --- | --- |
//! | [`tato`] | Live AuthKey + MTProto via embedded tatotalk-cli |
//! | Telegram | Queued (TED-17) — add `telegram` here later; same IPC ops |

pub mod authkey;
mod dialogs;
pub mod media_loc;
pub mod tato;

// pub mod telegram; // later — same ConnectorHandler surface as tato
