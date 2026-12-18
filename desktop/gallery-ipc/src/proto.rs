//! RPC envelopes mirroring the Android Tato provider contract.

use gallery_core::CHUNK_BYTES;
use serde::{Deserialize, Serialize};

/// Framing / handshake protocol revision for this crate.
pub const PROTOCOL_VERSION: u32 = 1;

/// High-level ops that mirror the Android Tato provider contract.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorOp {
    Identity,
    Capabilities,
    Channels,
    Page,
    Thumb,
    Range,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capabilities {
    pub protocol: u32,
    pub max_range: u32,
    pub rpc_block: u32,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            // Protocol-2 alignment (128 KiB). Cap max_range to one rpc_block so
            // hex-encoded IPC responses stay under the preferred ~1 MiB frame
            // budget (1 MiB binary → 2 MiB hex exceeds MAX_FRAME_BYTES).
            protocol: 2,
            max_range: CHUNK_BYTES,
            rpc_block: CHUNK_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PeerRole {
    Gallery,
    Connector,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Identity {
    pub account: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_key: Option<String>,
    /// The source listed this dialog without a verified route for paging it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageResult {
    pub items: Vec<MediaRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaRow {
    pub id: String,
    pub channel: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub date: i64,
    pub width: u32,
    pub height: u32,
    pub duration: u32,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_key: Option<String>,
}

/// Wire envelopes (JSON inside length-prefixed frames).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Envelope {
    Hello(Hello),
    HelloAck(HelloAck),
    Auth(AuthMsg),
    Ready(Ready),
    Error(ErrorBody),
    Request(Request),
    Response(Response),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub role: PeerRole,
    pub protocol: u32,
    /// 32-byte challenge (hex on the wire).
    pub challenge_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloAck {
    pub role: PeerRole,
    pub protocol: u32,
    pub challenge_hex: String,
    /// HMAC proof from the connector.
    pub proof_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthMsg {
    pub proof_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ready {
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorBody {
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub op: ConnectorOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<Vec<ChannelInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageResult>,
    /// Raw bytes for thumb/range as hex (connectors untrusted; gallery validates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_hex: Option<String>,
}

impl Envelope {
    pub fn type_name(&self) -> &'static str {
        match self {
            Envelope::Hello(_) => "hello",
            Envelope::HelloAck(_) => "hello_ack",
            Envelope::Auth(_) => "auth",
            Envelope::Ready(_) => "ready",
            Envelope::Error(_) => "error",
            Envelope::Request(_) => "request",
            Envelope::Response(_) => "response",
        }
    }
}
