//! Connector-side IPC server helpers (used by connector-tato smoke stub).

use crate::auth::{
    connector_proof, fresh_challenge, verify_gallery_proof, InstallSecret,
};
use crate::codec::{recv_envelope, send_envelope};
use crate::error::{IpcError, Result};
use crate::proto::{
    Capabilities, ChannelInfo, ConnectorOp, Envelope, ErrorBody, HelloAck, Identity, MediaRow,
    PeerRole, Ready, Request, Response, PROTOCOL_VERSION,
};
use crate::transport::{resolve_endpoint, IpcListener, IpcStream};
use crate::validate::{validate_account, validate_channel_id, validate_range, validate_revision};

/// Handler for authenticated connector RPC (stub or real tato later).
pub trait ConnectorHandler {
    fn identity(&mut self) -> Result<Identity>;
    fn capabilities(&mut self) -> Capabilities;
    fn channels(&mut self, account: &str) -> Result<Vec<ChannelInfo>>;

    /// Optional ops — default stubs reject until a later phase.
    fn page(&mut self, _req: &Request) -> Result<Response> {
        Err(IpcError::Other("page not implemented".into()))
    }

    fn thumb(&mut self, _req: &Request) -> Result<Response> {
        Err(IpcError::Other("thumb not implemented".into()))
    }

    fn range(&mut self, _req: &Request) -> Result<Response> {
        Err(IpcError::Other("range not implemented".into()))
    }
}

/// Fake Tato data for IPC smoke tests (no network / no tatotalk).
#[derive(Debug, Default)]
pub struct SmokeHandler {
    pub account: String,
    pub channels: Vec<ChannelInfo>,
    pub caps: Capabilities,
    pub page_items: Vec<MediaRow>,
    pub thumb_bytes: Vec<u8>,
    pub range_bytes: Vec<u8>,
}

impl SmokeHandler {
    pub fn demo() -> Self {
        Self {
            account: "smoke-account-tato-001".into(),
            channels: vec![
                ChannelInfo {
                    id: "ch-demo-1".into(),
                    title: "Demo Channel".into(),
                    peer_key: Some("peer:demo".into()),
                },
                ChannelInfo {
                    id: "ch-demo-2".into(),
                    title: "Second Channel".into(),
                    peer_key: None,
                },
            ],
            caps: Capabilities::default(),
            page_items: vec![MediaRow {
                id: "1001".into(),
                channel: "ch-demo-1".into(),
                name: "demo.jpg".into(),
                mime: "image/jpeg".into(),
                size: 131_072,
                date: 1_700_000_000,
                width: 640,
                height: 480,
                duration: 0,
                revision: "rev-demo-1001".into(),
                content_key: Some("ck-demo-1001".into()),
            }],
            // Deterministic fixture bytes (not real media).
            thumb_bytes: b"SMOKE-THUMB".to_vec(),
            range_bytes: vec![0xABu8; 4096],
        }
    }
}

impl ConnectorHandler for SmokeHandler {
    fn identity(&mut self) -> Result<Identity> {
        Ok(Identity {
            account: self.account.clone(),
        })
    }

    fn capabilities(&mut self) -> Capabilities {
        self.caps.clone()
    }

    fn channels(&mut self, account: &str) -> Result<Vec<ChannelInfo>> {
        validate_account(account)?;
        if account != self.account {
            return Err(IpcError::Other("account mismatch".into()));
        }
        Ok(self.channels.clone())
    }

    fn page(&mut self, req: &Request) -> Result<Response> {
        let channel = req
            .channel
            .as_deref()
            .ok_or_else(|| IpcError::Other("channel required".into()))?;
        validate_channel_id(channel)?;
        let items: Vec<MediaRow> = self
            .page_items
            .iter()
            .filter(|m| m.channel == channel)
            .cloned()
            .collect();
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: Some(crate::proto::PageResult {
                items,
                next: None,
                newest: Some("1001".into()),
            }),
            data_hex: None,
        })
    }

    fn thumb(&mut self, req: &Request) -> Result<Response> {
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: None,
            data_hex: Some(hex::encode(&self.thumb_bytes)),
        })
    }

    fn range(&mut self, req: &Request) -> Result<Response> {
        let offset = req.offset.unwrap_or(0) as usize;
        let length = req.length.unwrap_or(0) as usize;
        let end = offset.saturating_add(length).min(self.range_bytes.len());
        let start = offset.min(end);
        let slice = &self.range_bytes[start..end];
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: None,
            data_hex: Some(hex::encode(slice)),
        })
    }
}

/// Bind the platform endpoint and serve sessions until `serve_one` returns.
pub struct ConnectorServer {
    listener: IpcListener,
    secret: InstallSecret,
}

impl ConnectorServer {
    pub fn bind(endpoint: Option<&str>, secret: InstallSecret) -> Result<Self> {
        let ep = resolve_endpoint(endpoint);
        let listener = IpcListener::bind(&ep)?;
        Ok(Self { listener, secret })
    }

    pub fn endpoint(&self) -> &str {
        self.listener.endpoint()
    }

    /// Accept one client, authenticate, handle requests until disconnect.
    pub fn serve_one<H: ConnectorHandler>(&mut self, handler: &mut H) -> Result<()> {
        let mut stream = self.listener.accept()?;
        let caps = handshake_as_connector(&mut stream, &self.secret, handler.capabilities())?;
        serve_requests(&mut stream, handler, &caps)
    }
}

fn handshake_as_connector(
    stream: &mut IpcStream,
    secret: &InstallSecret,
    capabilities: Capabilities,
) -> Result<Capabilities> {
    let hello = match recv_envelope(stream)? {
        Envelope::Hello(h) => h,
        other => return Err(IpcError::UnexpectedMessage(other.type_name().into())),
    };
    if hello.role != PeerRole::Gallery {
        return Err(IpcError::AuthFailed);
    }
    if hello.protocol != PROTOCOL_VERSION {
        let _ = send_envelope(
            stream,
            &Envelope::Error(ErrorBody {
                code: "protocol".into(),
                detail: format!(
                    "expected {PROTOCOL_VERSION}, got {}",
                    hello.protocol
                ),
            }),
        );
        return Err(IpcError::ProtocolMismatch {
            peer: hello.protocol,
            local: PROTOCOL_VERSION,
        });
    }

    let gallery_nonce = decode_32(&hello.challenge_hex)?;
    let connector_nonce = fresh_challenge();
    let proof = connector_proof(secret, &gallery_nonce, &connector_nonce);
    send_envelope(
        stream,
        &Envelope::HelloAck(HelloAck {
            role: PeerRole::Connector,
            protocol: PROTOCOL_VERSION,
            challenge_hex: hex::encode(connector_nonce),
            proof_hex: hex::encode(proof),
        }),
    )?;

    let auth = match recv_envelope(stream)? {
        Envelope::Auth(a) => a,
        Envelope::Error(_) => return Err(IpcError::AuthFailed),
        other => return Err(IpcError::UnexpectedMessage(other.type_name().into())),
    };
    let g_proof = decode_32(&auth.proof_hex)?;
    if let Err(e) = verify_gallery_proof(secret, &gallery_nonce, &connector_nonce, &g_proof) {
        let _ = send_envelope(
            stream,
            &Envelope::Error(ErrorBody {
                code: "auth".into(),
                detail: "gallery proof rejected".into(),
            }),
        );
        return Err(e);
    }

    send_envelope(
        stream,
        &Envelope::Ready(Ready {
            capabilities: capabilities.clone(),
        }),
    )?;
    Ok(capabilities)
}

fn serve_requests<H: ConnectorHandler>(
    stream: &mut IpcStream,
    handler: &mut H,
    session_caps: &Capabilities,
) -> Result<()> {
    loop {
        let env = match recv_envelope(stream) {
            Ok(e) => e,
            Err(IpcError::Incomplete) => return Ok(()),
            Err(IpcError::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(())
            }
            Err(e) => return Err(e),
        };
        match env {
            Envelope::Request(req) => {
                let resp = dispatch(handler, &req, session_caps);
                send_envelope(stream, &Envelope::Response(resp))?;
            }
            other => {
                send_envelope(
                    stream,
                    &Envelope::Error(ErrorBody {
                        code: "unexpected".into(),
                        detail: other.type_name().into(),
                    }),
                )?;
            }
        }
    }
}

fn dispatch<H: ConnectorHandler>(
    handler: &mut H,
    req: &Request,
    session_caps: &Capabilities,
) -> Response {
    let fail = |id: u64, msg: String| Response {
        id,
        ok: false,
        error: Some(msg),
        identity: None,
        capabilities: None,
        channels: None,
        page: None,
        data_hex: None,
    };

    match req.op {
        ConnectorOp::Identity => match handler.identity() {
            Ok(identity) => Response {
                id: req.id,
                ok: true,
                error: None,
                identity: Some(identity),
                capabilities: None,
                channels: None,
                page: None,
                data_hex: None,
            },
            Err(e) => fail(req.id, e.to_string()),
        },
        ConnectorOp::Capabilities => {
            if let Some(account) = &req.account {
                if let Err(e) = validate_account(account) {
                    return fail(req.id, e.to_string());
                }
            }
            Response {
                id: req.id,
                ok: true,
                error: None,
                identity: None,
                capabilities: Some(handler.capabilities()),
                channels: None,
                page: None,
                data_hex: None,
            }
        }
        ConnectorOp::Channels => {
            let Some(account) = req.account.as_deref() else {
                return fail(req.id, "account required".into());
            };
            match handler.channels(account) {
                Ok(channels) => Response {
                    id: req.id,
                    ok: true,
                    error: None,
                    identity: None,
                    capabilities: None,
                    channels: Some(channels),
                    page: None,
                    data_hex: None,
                },
                Err(e) => fail(req.id, e.to_string()),
            }
        }
        ConnectorOp::Page => {
            if let Some(ch) = req.channel.as_deref() {
                if let Err(e) = validate_channel_id(ch) {
                    return fail(req.id, e.to_string());
                }
            }
            match handler.page(req) {
                Ok(r) => r,
                Err(e) => fail(req.id, e.to_string()),
            }
        }
        ConnectorOp::Thumb | ConnectorOp::Range => {
            if let (Some(off), Some(len)) = (req.offset, req.length) {
                if let Err(e) = validate_range(off, len, session_caps) {
                    return fail(req.id, e.to_string());
                }
            }
            if let Some(rev) = req.revision.as_deref() {
                if let Err(e) = validate_revision(rev) {
                    return fail(req.id, e.to_string());
                }
            } else {
                return fail(req.id, "revision required".into());
            }
            let result = if req.op == ConnectorOp::Thumb {
                handler.thumb(req)
            } else {
                handler.range(req)
            };
            match result {
                Ok(r) => r,
                Err(e) => fail(req.id, e.to_string()),
            }
        }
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
