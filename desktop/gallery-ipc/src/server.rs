//! Connector-side IPC server helpers (used by gallery-connector).

use crate::auth::{connector_proof, fresh_challenge, verify_gallery_proof, InstallSecret};
use crate::codec::{recv_envelope, send_envelope};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::{IpcError, Result};
use crate::fixture::{DEMO_JPEG, DEMO_MP4, DEMO_PNG, DEMO_VIDEO_SIZE};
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
        let jpeg = DEMO_JPEG.to_vec();
        let png = DEMO_PNG.to_vec();
        let size = jpeg.len() as u64;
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
            page_items: vec![
                MediaRow {
                    id: "1001".into(),
                    channel: "ch-demo-1".into(),
                    name: "demo.jpg".into(),
                    mime: "image/jpeg".into(),
                    size,
                    date: 1_700_000_000,
                    width: 64,
                    height: 48,
                    duration: 0,
                    revision: "rev-demo-1001".into(),
                    content_key: Some("ck-demo-1001".into()),
                },
                MediaRow {
                    id: "1002".into(),
                    channel: "ch-demo-1".into(),
                    name: "demo.png".into(),
                    mime: "image/png".into(),
                    size: png.len() as u64,
                    date: 1_700_000_001,
                    width: 1,
                    height: 1,
                    duration: 0,
                    revision: "rev-demo-1002".into(),
                    content_key: Some("ck-demo-1002".into()),
                },
                MediaRow {
                    id: "1003".into(),
                    channel: "ch-demo-1".into(),
                    name: "demo-stream.mp4".into(),
                    mime: "video/mp4".into(),
                    size: DEMO_VIDEO_SIZE,
                    date: 1_700_000_002,
                    width: 320,
                    height: 240,
                    duration: 8,
                    revision: "rev-demo-1003".into(),
                    content_key: Some("ck-demo-1003".into()),
                },
            ],
            // Default thumb/range body for JPEG (tests mutate these).
            thumb_bytes: jpeg.clone(),
            range_bytes: jpeg,
        }
    }

    fn body_for(&self, row: &MediaRow) -> Vec<u8> {
        if row.mime.starts_with("video/") {
            return DEMO_MP4.to_vec();
        }
        if row.mime == "image/png" {
            return DEMO_PNG.to_vec();
        }
        if row.id == "1001" || row.mime.contains("jpeg") {
            return self.range_bytes.clone();
        }
        self.range_bytes.clone()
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
        let rev = req
            .revision
            .as_deref()
            .ok_or_else(|| IpcError::Other("revision required".into()))?;
        validate_revision(rev)?;
        let row = self.page_items.iter().find(|m| {
            Some(m.id.as_str()) == req.message_id.as_deref()
                && Some(m.channel.as_str()) == req.channel.as_deref()
        });
        if let Some(row) = row {
            if row.revision != rev {
                return Err(IpcError::Other("revision mismatch".into()));
            }
        }
        let bytes = match row {
            Some(row) if row.mime == "image/png" => DEMO_PNG.to_vec(),
            Some(row) if row.mime.starts_with("video/") => self.thumb_bytes.clone(),
            _ => self.thumb_bytes.clone(),
        };
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: None,
            data_hex: Some(hex::encode(bytes)),
        })
    }

    fn range(&mut self, req: &Request) -> Result<Response> {
        let rev = req
            .revision
            .as_deref()
            .ok_or_else(|| IpcError::Other("revision required".into()))?;
        validate_revision(rev)?;
        let row = self
            .page_items
            .iter()
            .find(|m| {
                Some(m.id.as_str()) == req.message_id.as_deref()
                    && Some(m.channel.as_str()) == req.channel.as_deref()
            })
            .cloned();
        if let Some(ref row) = row {
            if row.revision != rev {
                return Err(IpcError::Other("revision mismatch".into()));
            }
        }
        let offset = req.offset.unwrap_or(0) as usize;
        let length = req.length.unwrap_or(0) as usize;
        if length == 0 {
            return Err(IpcError::Other("length required".into()));
        }

        let body = match row.as_ref() {
            Some(row) => self.body_for(row),
            None => self.range_bytes.clone(),
        };
        let end = offset.saturating_add(length).min(body.len());
        let start = offset.min(end);
        let slice = &body[start..end];
        if slice.len() != length.min(body.len().saturating_sub(offset)) {
            return Err(IpcError::Other("E_TRANSFER_INCOMPLETE".into()));
        }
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
        stream.set_deadline(Instant::now() + AUTH_TIMEOUT);
        let caps = handshake_as_connector(&mut stream, &self.secret, handler.capabilities())?;
        serve_requests(&mut stream, |req| dispatch(handler, req, &caps))
    }

    /// A slow handshake or idle client must not hold the source connection.
    /// The source is serialized only for the duration of an individual RPC.
    pub fn serve<H: ConnectorHandler + Send + 'static>(&mut self, mut handler: H) -> Result<()> {
        let caps = handler.capabilities();
        let source = Arc::new(SourceAccess {
            account: handler.identity()?.account,
            state: Mutex::new(SourceState {
                handler: Some(handler),
                waiting_ranges: 0,
            }),
            available: Condvar::new(),
        });
        let secret = Arc::new(InstallSecret::from_bytes(*self.secret.as_bytes()));
        let mut workers: Vec<JoinHandle<()>> = Vec::new();
        loop {
            let mut stream = self.listener.accept()?;
            workers.retain(|worker| !worker.is_finished());
            if workers.len() >= 12 {
                continue;
            }
            let (source, secret, caps) = (Arc::clone(&source), Arc::clone(&secret), caps.clone());
            workers.push(
                thread::Builder::new()
                    .name("gallery-ipc".into())
                    .spawn(move || {
                        stream.set_deadline(Instant::now() + AUTH_TIMEOUT);
                        if let Ok(caps) = handshake_as_connector(&mut stream, &secret, caps) {
                            let _ = serve_requests(&mut stream, |req| source.run(req, &caps));
                        }
                    })?,
            );
        }
    }
}

const AUTH_TIMEOUT: Duration = Duration::from_secs(3);
const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

struct SourceState<H> {
    handler: Option<H>,
    waiting_ranges: usize,
}

struct SourceAccess<H> {
    account: String,
    state: Mutex<SourceState<H>>,
    available: Condvar,
}

impl<H: ConnectorHandler> SourceAccess<H> {
    fn run(&self, req: &Request, caps: &Capabilities) -> Response {
        if !matches!(req.op, ConnectorOp::Identity) && req.account.as_deref() != Some(&self.account)
        {
            return failed_response(req.id, "account mismatch".into());
        }
        let wants_range = matches!(req.op, ConnectorOp::Range);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.waiting_ranges += usize::from(wants_range);
        let (mut state, _) = self
            .available
            .wait_timeout_while(state, Duration::from_secs(5), |state| {
                state.handler.is_none() || (!wants_range && state.waiting_ranges != 0)
            })
            .unwrap_or_else(|error| error.into_inner());
        state.waiting_ranges -= usize::from(wants_range);
        if !wants_range && state.waiting_ranges != 0 {
            return failed_response(req.id, IpcError::SourceUnavailable.to_string());
        }
        let Some(mut handler) = state.handler.take() else {
            self.available.notify_all();
            return failed_response(req.id, IpcError::SourceUnavailable.to_string());
        };
        drop(state);
        let response = dispatch(&mut handler, req, caps);
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .handler = Some(handler);
        self.available.notify_all();
        response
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
                detail: format!("expected {PROTOCOL_VERSION}, got {}", hello.protocol),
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

fn serve_requests(stream: &mut IpcStream, mut run: impl FnMut(&Request) -> Response) -> Result<()> {
    loop {
        stream.set_deadline(Instant::now() + SESSION_IDLE_TIMEOUT);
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
        stream.set_deadline(Instant::now() + SEND_TIMEOUT);
        match env {
            Envelope::Request(req) => {
                let req_id = req.id;
                let resp = run(&req);
                stream.set_deadline(Instant::now() + SEND_TIMEOUT);
                // Never tear down the connector process on an oversized response —
                // tell the gallery and keep the session.
                match send_envelope(stream, &Envelope::Response(resp)) {
                    Ok(()) => {}
                    Err(IpcError::FrameTooLarge) => {
                        let fail = Response {
                            id: req_id,
                            ok: false,
                            error: Some(format!(
                                "response exceeds MAX_FRAME_BYTES ({})",
                                crate::MAX_FRAME_BYTES
                            )),
                            identity: None,
                            capabilities: None,
                            channels: None,
                            page: None,
                            data_hex: None,
                        };
                        send_envelope(stream, &Envelope::Response(fail))?;
                    }
                    Err(e) => return Err(e),
                }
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

fn failed_response(id: u64, msg: String) -> Response {
    Response {
        id,
        ok: false,
        error: Some(msg),
        identity: None,
        capabilities: None,
        channels: None,
        page: None,
        data_hex: None,
    }
}

fn dispatch<H: ConnectorHandler>(
    handler: &mut H,
    req: &Request,
    session_caps: &Capabilities,
) -> Response {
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
            Err(e) => failed_response(req.id, e.to_string()),
        },
        ConnectorOp::Capabilities => {
            if let Some(account) = &req.account {
                if let Err(e) = validate_account(account) {
                    return failed_response(req.id, e.to_string());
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
                return failed_response(req.id, "account required".into());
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
                Err(e) => failed_response(req.id, e.to_string()),
            }
        }
        ConnectorOp::Page => {
            if let Some(ch) = req.channel.as_deref() {
                if let Err(e) = validate_channel_id(ch) {
                    return failed_response(req.id, e.to_string());
                }
            }
            match handler.page(req) {
                Ok(r) => r,
                Err(e) => failed_response(req.id, e.to_string()),
            }
        }
        ConnectorOp::Thumb | ConnectorOp::Range => {
            if let (Some(off), Some(len)) = (req.offset, req.length) {
                if let Err(e) = validate_range(off, len, session_caps) {
                    return failed_response(req.id, e.to_string());
                }
            }
            if let Some(rev) = req.revision.as_deref() {
                if let Err(e) = validate_revision(rev) {
                    return failed_response(req.id, e.to_string());
                }
            } else {
                return failed_response(req.id, "revision required".into());
            }
            let result = if req.op == ConnectorOp::Thumb {
                handler.thumb(req)
            } else {
                handler.range(req)
            };
            match result {
                Ok(r) => r,
                Err(e) => failed_response(req.id, e.to_string()),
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
