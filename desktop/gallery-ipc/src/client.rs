//! Gallery-side IPC client (no network crates — local transport only).

use crate::auth::{fresh_challenge, gallery_proof, verify_connector_proof, InstallSecret};
use crate::codec::{recv_envelope, send_envelope};
use crate::error::{IpcError, Result};
use crate::proto::{
    AuthMsg, Capabilities, ChannelInfo, ConnectorOp, Envelope, Hello, Identity, PeerRole, Request,
    Response, PROTOCOL_VERSION,
};
use crate::transport::{connect_until, resolve_endpoint, IpcStream, OPEN_TIMEOUT};
use std::sync::{atomic::AtomicBool, Arc};
use std::time::{Duration, Instant};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
use crate::validate::validate_response;

/// Authenticated gallery client session.
pub struct GalleryClient {
    stream: Option<IpcStream>,
    capabilities: Capabilities,
    next_id: u64,
}

impl GalleryClient {
    /// Connect to `endpoint` (or default / `GALLERY_IPC_ENDPOINT`) and complete mutual auth.
    pub fn connect(endpoint: Option<&str>, secret: &InstallSecret) -> Result<Self> {
        Self::connect_until(endpoint, secret, Instant::now() + OPEN_TIMEOUT, None)
    }

    pub fn connect_until(
        endpoint: Option<&str>,
        secret: &InstallSecret,
        deadline: Instant,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        let ep = resolve_endpoint(endpoint);
        let mut stream = connect_until(&ep, deadline, cancel)?;
        let capabilities = handshake_as_gallery(&mut stream, secret)?;
        Ok(Self {
            stream: Some(stream),
            capabilities,
            next_id: 1,
        })
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    pub fn identity(&mut self) -> Result<Identity> {
        self.identity_until(Instant::now() + RPC_TIMEOUT)
    }

    pub fn identity_until(&mut self, deadline: Instant) -> Result<Identity> {
        let resp = self.call_until(
            deadline,
            Request {
                id: 0,
                op: ConnectorOp::Identity,
                account: None,
                channel: None,
                message_id: None,
                cursor: None,
                limit: None,
                offset: None,
                length: None,
                revision: None,
            },
        )?;
        resp.identity
            .ok_or_else(|| IpcError::BadPayload("missing identity".into()))
    }

    pub fn channels(&mut self, account: &str) -> Result<Vec<ChannelInfo>> {
        let resp = self.call(Request {
            id: 0,
            op: ConnectorOp::Channels,
            account: Some(account.to_string()),
            channel: None,
            message_id: None,
            cursor: None,
            limit: None,
            offset: None,
            length: None,
            revision: None,
        })?;
        Ok(resp.channels.unwrap_or_default())
    }

    pub fn query_capabilities(&mut self, account: &str) -> Result<Capabilities> {
        let resp = self.call(Request {
            id: 0,
            op: ConnectorOp::Capabilities,
            account: Some(account.to_string()),
            channel: None,
            message_id: None,
            cursor: None,
            limit: None,
            offset: None,
            length: None,
            revision: None,
        })?;
        resp.capabilities
            .ok_or_else(|| IpcError::BadPayload("missing capabilities".into()))
    }

    pub fn page(
        &mut self,
        account: &str,
        channel: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<crate::proto::PageResult> {
        let resp = self.call(Request {
            id: 0,
            op: ConnectorOp::Page,
            account: Some(account.to_string()),
            channel: Some(channel.to_string()),
            message_id: None,
            cursor: cursor.map(|c| c.to_string()),
            limit,
            offset: None,
            length: None,
            revision: None,
        })?;
        resp.page
            .ok_or_else(|| IpcError::BadPayload("missing page".into()))
    }

    pub fn thumb(
        &mut self,
        account: &str,
        channel: &str,
        message_id: &str,
        revision: &str,
    ) -> Result<Vec<u8>> {
        let resp = self.call(Request {
            id: 0,
            op: ConnectorOp::Thumb,
            account: Some(account.to_string()),
            channel: Some(channel.to_string()),
            message_id: Some(message_id.to_string()),
            cursor: None,
            limit: None,
            offset: None,
            length: None,
            revision: Some(revision.to_string()),
        })?;
        decode_data_hex(resp.data_hex.as_deref())
    }

    pub fn range(
        &mut self,
        account: &str,
        channel: &str,
        message_id: &str,
        revision: &str,
        offset: u64,
        length: u32,
    ) -> Result<Vec<u8>> {
        let resp = self.call(Request {
            id: 0,
            op: ConnectorOp::Range,
            account: Some(account.to_string()),
            channel: Some(channel.to_string()),
            message_id: Some(message_id.to_string()),
            cursor: None,
            limit: None,
            offset: Some(offset),
            length: Some(length),
            revision: Some(revision.to_string()),
        })?;
        decode_data_hex(resp.data_hex.as_deref())
    }

    fn call(&mut self, req: Request) -> Result<Response> {
        self.call_until(Instant::now() + RPC_TIMEOUT, req)
    }

    fn call_until(&mut self, deadline: Instant, mut req: Request) -> Result<Response> {
        // A failed exchange may leave a partial frame or a late reply on the wire.
        // Only return the stream to the session after receiving a matching response.
        let mut stream = self.stream.take().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotConnected, "IPC session closed")
        })?;
        stream.set_deadline(deadline);
        req.id = self.next_id;
        self.next_id += 1;
        let expected_id = req.id;
        let is_thumbnail = matches!(req.op, ConnectorOp::Thumb);
        let is_media = matches!(
            req.op,
            ConnectorOp::Page | ConnectorOp::Thumb | ConnectorOp::Range
        );
        send_envelope(&mut stream, &Envelope::Request(req))?;
        match recv_envelope(&mut stream)? {
            Envelope::Response(resp) => {
                if resp.id != expected_id {
                    return Err(IpcError::UnexpectedMessage(
                        "response id does not match request".into(),
                    ));
                }
                validate_response(&resp, &self.capabilities)?;
                self.stream = Some(stream);
                if !resp.ok {
                    let message = resp.error.unwrap_or_else(|| "remote error".into());
                    return Err(
                        if is_thumbnail && message == IpcError::ThumbnailUnavailable.to_string() {
                            IpcError::ThumbnailUnavailable
                        } else if is_media && message == IpcError::DialogUnavailable.to_string() {
                            IpcError::DialogUnavailable
                        } else if message == IpcError::SourceUnavailable.to_string() {
                            IpcError::SourceUnavailable
                        } else {
                            IpcError::Other(message)
                        },
                    );
                }
                Ok(resp)
            }
            Envelope::Error(e) => Err(IpcError::Other(format!("{}: {}", e.code, e.detail))),
            other => Err(IpcError::UnexpectedMessage(other.type_name().into())),
        }
    }
}

fn handshake_as_gallery(stream: &mut IpcStream, secret: &InstallSecret) -> Result<Capabilities> {
    let gallery_nonce = fresh_challenge();
    send_envelope(
        stream,
        &Envelope::Hello(Hello {
            role: PeerRole::Gallery,
            protocol: PROTOCOL_VERSION,
            challenge_hex: hex::encode(gallery_nonce),
        }),
    )?;

    let ack = match recv_envelope(stream)? {
        Envelope::HelloAck(ack) => ack,
        Envelope::Error(e) => {
            return Err(IpcError::Other(format!(
                "auth error: {}: {}",
                e.code, e.detail
            )))
        }
        other => return Err(IpcError::UnexpectedMessage(other.type_name().into())),
    };

    if ack.role != PeerRole::Connector {
        return Err(IpcError::AuthFailed);
    }
    if ack.protocol != PROTOCOL_VERSION {
        return Err(IpcError::ProtocolMismatch {
            peer: ack.protocol,
            local: PROTOCOL_VERSION,
        });
    }

    let connector_nonce = decode_32(&ack.challenge_hex)?;
    let proof = decode_32(&ack.proof_hex)?;
    verify_connector_proof(secret, &gallery_nonce, &connector_nonce, &proof)?;

    let g_proof = gallery_proof(secret, &gallery_nonce, &connector_nonce);
    send_envelope(
        stream,
        &Envelope::Auth(AuthMsg {
            proof_hex: hex::encode(g_proof),
        }),
    )?;

    match recv_envelope(stream)? {
        Envelope::Ready(ready) => {
            if ready.capabilities.protocol == 0 {
                return Err(IpcError::Untrusted("capabilities.protocol".into()));
            }
            Ok(ready.capabilities)
        }
        Envelope::Error(e) => Err(IpcError::Other(format!(
            "authentication failed: {}: {}",
            e.code, e.detail
        ))),
        other => Err(IpcError::UnexpectedMessage(other.type_name().into())),
    }
}

fn decode_32(hex_str: &str) -> Result<[u8; 32]> {
    let raw = hex::decode(hex_str).map_err(|_| IpcError::AuthFailed)?;
    if raw.len() != 32 {
        return Err(IpcError::AuthFailed);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

fn decode_data_hex(data_hex: Option<&str>) -> Result<Vec<u8>> {
    let hex_str = data_hex.ok_or_else(|| IpcError::BadPayload("missing data_hex".into()))?;
    hex::decode(hex_str).map_err(|e| IpcError::BadPayload(format!("bad data_hex: {e}")))
}
