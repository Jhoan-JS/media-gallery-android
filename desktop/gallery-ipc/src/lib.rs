//! Gallery ↔ connector framed IPC.
//!
//! - Length-prefixed frames (`u32` LE + JSON envelope)
//! - Transport: Unix domain sockets (Linux) / named pipes (Windows)
//! - Mutual auth: challenge + per-install shared secret (HMAC-SHA256)
//! - Capability negotiation on `Ready`
//! - Connector responses treated as untrusted (validate lengths / offsets / revisions)
//!
//! This crate must not pull TCP/HTTP/MTProto dependencies. Gallery binaries stay offline.

mod auth;
mod client;
mod codec;
mod error;
mod fixture;
mod frame;
mod pairing;
mod proto;
mod server;
mod transport;
mod validate;

pub use auth::{fresh_challenge, InstallSecret};
pub use client::GalleryClient;
pub use error::{
    max_ipc_binary_bytes, IpcError, Result, MAX_FRAME_BYTES, PREFERRED_MAX_FRAME_BYTES,
};
pub use fixture::{DEMO_JPEG, DEMO_MP4, DEMO_PNG, DEMO_VIDEO_SIZE};
pub use pairing::{
    default_secret_path, load_or_create as load_or_create_secret, resolve_install_secret,
};
pub use frame::{decode_frame_len, encode_frame_len, read_frame, write_frame, FRAME_LEN_SIZE};
pub use proto::{
    Capabilities, ChannelInfo, ConnectorOp, Envelope, Identity, MediaRow, PageResult, PeerRole,
    Request, Response, PROTOCOL_VERSION,
};
pub use server::{ConnectorHandler, ConnectorServer, SmokeHandler};
pub use transport::{connect, default_endpoint, resolve_endpoint, IpcListener, IpcStream};
pub use validate::{
    validate_account, validate_channel_id, validate_frame_len, validate_range, validate_response,
    validate_revision,
};
