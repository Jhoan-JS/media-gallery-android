//! End-to-end framed IPC: auth success, auth failure, identity/channels,
//! frame-size limits / chunked ranges.

use gallery_ipc::{
    max_ipc_binary_bytes, Capabilities, ChannelInfo, ConnectorHandler, ConnectorServer,
    GalleryClient, Identity, InstallSecret, IpcError, Request, Response, Result, SmokeHandler,
    MAX_FRAME_BYTES, PREFERRED_MAX_FRAME_BYTES,
};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

fn test_endpoint() -> String {
    #[cfg(unix)]
    {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "gallery-ipc-test-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        path.to_string_lossy().into_owned()
    }
    #[cfg(windows)]
    {
        format!(
            r"\\.\pipe\gallery-ipc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }
}

#[test]
fn auth_and_channels_roundtrip() {
    let endpoint = test_endpoint();
    let secret = InstallSecret::generate();
    let barrier = Arc::new(Barrier::new(2));

    let endpoint_s = endpoint.clone();
    let secret_s = InstallSecret::from_bytes(*secret.as_bytes());
    let barrier_s = Arc::clone(&barrier);
    let server = thread::spawn(move || {
        let mut srv = ConnectorServer::bind(Some(&endpoint_s), secret_s).unwrap();
        barrier_s.wait();
        let mut handler = SmokeHandler::demo();
        srv.serve_one(&mut handler).unwrap();
    });

    barrier.wait();
    // Brief yield so accept is blocked before connect (esp. named pipes).
    thread::sleep(Duration::from_millis(50));

    let mut client = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    assert_eq!(client.capabilities().protocol, 2);
    assert!(client.capabilities().max_range <= MAX_FRAME_BYTES as u32);

    let id = client.identity().unwrap();
    assert_eq!(id.account, "smoke-account-tato-001");

    let caps = client.query_capabilities(&id.account).unwrap();
    assert_eq!(caps.rpc_block, 131_072);

    let channels = client.channels(&id.account).unwrap();
    assert_eq!(channels.len(), 2);
    assert_eq!(channels[0].id, "ch-demo-1");

    let page = client
        .page(&id.account, "ch-demo-1", None, Some(50))
        .unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.items[0].id, "1001");
    assert_eq!(page.items[1].mime, "image/png");
    assert_eq!(page.items[2].mime, "video/mp4");

    let thumb = client
        .thumb(&id.account, "ch-demo-1", "1001", "rev-demo-1001")
        .unwrap();
    assert_eq!(thumb, gallery_ipc::DEMO_JPEG);

    let length = page.items[0].size as u32;
    let range = client
        .range(&id.account, "ch-demo-1", "1001", "rev-demo-1001", 0, length)
        .unwrap();
    assert_eq!(range, gallery_ipc::DEMO_JPEG);

    // Closing the client ends the server read loop.
    drop(client);
    server.join().unwrap();
}

#[test]
fn auth_fails_with_wrong_secret() {
    let endpoint = test_endpoint();
    let server_secret = InstallSecret::generate();
    let client_secret = InstallSecret::generate();
    assert_ne!(server_secret, client_secret);

    let barrier = Arc::new(Barrier::new(2));
    let endpoint_s = endpoint.clone();
    let barrier_s = Arc::clone(&barrier);
    let server = thread::spawn(move || {
        let mut srv = ConnectorServer::bind(Some(&endpoint_s), server_secret).unwrap();
        barrier_s.wait();
        let mut handler = SmokeHandler::demo();
        // Expect auth failure / short session.
        let _ = srv.serve_one(&mut handler);
    });

    barrier.wait();
    thread::sleep(Duration::from_millis(50));

    let err = match GalleryClient::connect(Some(&endpoint), &client_secret) {
        Ok(_) => panic!("expected auth failure with mismatched secret"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("auth") || msg.contains("Auth") || msg.contains("authentication"),
        "unexpected error: {msg}"
    );

    let _ = server.join();
}

#[test]
fn negotiated_max_range_fits_preferred_hex_frame() {
    let caps = Capabilities::default();
    assert_eq!(caps.max_range, caps.rpc_block);
    assert!(caps.max_range as usize <= max_ipc_binary_bytes());
    // Hex of max_range binary stays under preferred ~1 MiB wire budget.
    assert!(
        (caps.max_range as usize) * 2 + 4096 <= PREFERRED_MAX_FRAME_BYTES,
        "hex of max_range must fit preferred frame"
    );
    assert!(max_ipc_binary_bytes() * 2 + 4096 <= MAX_FRAME_BYTES);
}

#[test]
fn chunked_128kib_range_roundtrip() {
    let endpoint = test_endpoint();
    let secret = InstallSecret::generate();
    let barrier = Arc::new(Barrier::new(2));

    let endpoint_s = endpoint.clone();
    let secret_s = InstallSecret::from_bytes(*secret.as_bytes());
    let barrier_s = Arc::clone(&barrier);
    let block = vec![0x5Au8; 131_072];
    let block_s = block.clone();
    let server = thread::spawn(move || {
        let mut srv = ConnectorServer::bind(Some(&endpoint_s), secret_s).unwrap();
        barrier_s.wait();
        let mut handler = SmokeHandler::demo();
        handler.range_bytes = block_s;
        // Keep page revision aligned so range checks pass.
        if let Some(row) = handler.page_items.first_mut() {
            row.size = 131_072;
        }
        srv.serve_one(&mut handler).unwrap();
    });

    barrier.wait();
    thread::sleep(Duration::from_millis(50));

    let mut client = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    assert_eq!(client.capabilities().max_range, 131_072);
    let id = client.identity().unwrap();
    let got = client
        .range(
            &id.account,
            "ch-demo-1",
            "1001",
            "rev-demo-1001",
            0,
            131_072,
        )
        .unwrap();
    assert_eq!(got, block);
    drop(client);
    server.join().unwrap();
}

/// Handler that returns a deliberately oversized `data_hex` (simulates a buggy
/// connector putting an entire MTProto payload into one IPC frame).
struct OversizedRangeHandler {
    inner: SmokeHandler,
}

impl ConnectorHandler for OversizedRangeHandler {
    fn identity(&mut self) -> Result<Identity> {
        self.inner.identity()
    }

    fn capabilities(&mut self) -> Capabilities {
        self.inner.capabilities()
    }

    fn channels(&mut self, account: &str) -> Result<Vec<ChannelInfo>> {
        self.inner.channels(account)
    }

    fn range(&mut self, req: &Request) -> Result<Response> {
        // Binary payload of MAX_FRAME_BYTES → hex doubles → frame encode fails.
        Ok(Response {
            id: req.id,
            ok: true,
            error: None,
            identity: None,
            capabilities: None,
            channels: None,
            page: None,
            data_hex: Some(hex::encode(vec![0u8; MAX_FRAME_BYTES])),
        })
    }
}

#[test]
fn oversized_range_returns_error_without_killing_session() {
    let endpoint = test_endpoint();
    let secret = InstallSecret::generate();
    let barrier = Arc::new(Barrier::new(2));

    let endpoint_s = endpoint.clone();
    let secret_s = InstallSecret::from_bytes(*secret.as_bytes());
    let barrier_s = Arc::clone(&barrier);
    let server = thread::spawn(move || {
        let mut srv = ConnectorServer::bind(Some(&endpoint_s), secret_s).unwrap();
        barrier_s.wait();
        let mut handler = OversizedRangeHandler {
            inner: SmokeHandler::demo(),
        };
        // Must complete cleanly (Ok) when the client disconnects — not FrameTooLarge.
        srv.serve_one(&mut handler)
            .expect("session must survive oversized response");
    });

    barrier.wait();
    thread::sleep(Duration::from_millis(50));

    let mut client = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    let id = client.identity().unwrap();
    // First call: error response (session still alive).
    let err = client
        .range(
            &id.account,
            "ch-demo-1",
            "1001",
            "rev-demo-1001",
            0,
            131_072,
        )
        .expect_err("oversized response must surface as RPC error");
    let msg = err.to_string();
    assert!(
        msg.contains("MAX_FRAME_BYTES") || msg.contains("exceeds"),
        "unexpected error: {msg}"
    );

    // Second call: session still accepts requests (still oversized → error, not hang/die).
    let err2 = client
        .range(
            &id.account,
            "ch-demo-1",
            "1001",
            "rev-demo-1001",
            0,
            131_072,
        )
        .expect_err("session must still respond");
    assert!(err2.to_string().contains("exceeds") || err2.to_string().contains("MAX_FRAME"));

    drop(client);
    server.join().unwrap();
}

#[test]
fn encode_frame_len_rejects_over_max() {
    assert!(matches!(
        gallery_ipc::encode_frame_len(MAX_FRAME_BYTES + 1),
        Err(IpcError::FrameTooLarge)
    ));
}

#[test]
fn authentication_counts_against_connection_deadline() {
    let endpoint = test_endpoint();
    let mut listener = gallery_ipc::IpcListener::bind(&endpoint).unwrap();
    let (keep_open, until_cleanup) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let _stream = listener.accept().unwrap();
        until_cleanup.recv().unwrap();
    });
    let secret = InstallSecret::generate();
    let start = std::time::Instant::now();
    let result = GalleryClient::connect_until(
        Some(&endpoint),
        &secret,
        start + Duration::from_millis(250),
        None,
    );
    keep_open.send(()).unwrap();
    server.join().unwrap();
    assert!(matches!(result, Err(IpcError::Io(ref error))
        if error.kind() == std::io::ErrorKind::TimedOut));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn cancel_interrupts_a_handshake_waiting_for_a_response() {
    let endpoint = test_endpoint();
    let mut listener = gallery_ipc::IpcListener::bind(&endpoint).unwrap();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_cancel = Arc::clone(&cancel);
    let (keep_open, until_cleanup) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let mut stream = listener.accept().unwrap();
        gallery_ipc::read_frame(&mut stream).unwrap(); // The gallery is awaiting HelloAck.
        server_cancel.store(true, std::sync::atomic::Ordering::Release);
        until_cleanup.recv().unwrap();
    });
    let start = std::time::Instant::now();
    let result = GalleryClient::connect_until(
        Some(&endpoint),
        &InstallSecret::generate(),
        start + Duration::from_secs(5),
        Some(cancel),
    );
    keep_open.send(()).unwrap();
    server.join().unwrap();
    assert!(matches!(result, Err(IpcError::Io(ref error))
        if error.to_string() == "IPC operation cancelled"));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn connecting_to_missing_endpoint_observes_cancellation() {
    let secret = InstallSecret::generate();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let result = GalleryClient::connect_until(
        Some(&test_endpoint()),
        &secret,
        std::time::Instant::now() + Duration::from_secs(3),
        Some(cancel),
    );
    assert!(matches!(result, Err(IpcError::Io(ref error))
        if error.to_string() == "IPC operation cancelled"));
    assert!(!result.err().unwrap().is_retryable_transport());
}

#[test]
fn thumbnail_absence_and_remote_disconnect_have_distinct_retry_policy() {
    struct MissingMedia;

    impl ConnectorHandler for MissingMedia {
        fn identity(&mut self) -> Result<Identity> {
            Ok(Identity {
                account: "missing-media-account".into(),
            })
        }

        fn capabilities(&mut self) -> Capabilities {
            Capabilities::default()
        }

        fn channels(&mut self, _account: &str) -> Result<Vec<ChannelInfo>> {
            Ok(Vec::new())
        }

        fn thumb(&mut self, _req: &Request) -> Result<Response> {
            Err(IpcError::ThumbnailUnavailable)
        }

        fn range(&mut self, _req: &Request) -> Result<Response> {
            Err(IpcError::SourceUnavailable)
        }
    }

    let endpoint = test_endpoint();
    let secret = InstallSecret::generate();
    let server_secret = InstallSecret::from_bytes(*secret.as_bytes());
    let mut server = ConnectorServer::bind(Some(&endpoint), server_secret).unwrap();
    let server = thread::spawn(move || server.serve_one(&mut MissingMedia).unwrap());
    let mut client = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    let account = client.identity().unwrap().account;
    let thumb_error = client.thumb(&account, "channel-1", "42", "r1").unwrap_err();
    assert!(matches!(thumb_error, IpcError::ThumbnailUnavailable));
    assert!(!thumb_error.is_retryable_transport());

    let range_error = client
        .range(&account, "channel-1", "42", "r1", 0, 16)
        .unwrap_err();
    assert!(matches!(range_error, IpcError::SourceUnavailable));
    assert!(range_error.is_retryable_transport());
    assert_eq!(client.identity().unwrap().account, account);

    drop(client);
    server.join().unwrap();
}

#[test]
fn timeout_closes_session_before_a_late_response_and_reconnect_recovers() {
    struct DelayedIdentity {
        seen: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl ConnectorHandler for DelayedIdentity {
        fn identity(&mut self) -> Result<Identity> {
            self.seen.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(5)).unwrap();
            SmokeHandler::demo().identity()
        }

        fn capabilities(&mut self) -> Capabilities {
            Capabilities::default()
        }

        fn channels(&mut self, _account: &str) -> Result<Vec<ChannelInfo>> {
            Ok(Vec::new())
        }
    }

    let endpoint = test_endpoint();
    let secret = InstallSecret::generate();
    let server_secret = InstallSecret::from_bytes(*secret.as_bytes());
    let mut server = ConnectorServer::bind(Some(&endpoint), server_secret).unwrap();
    let (seen, request_received) = std::sync::mpsc::channel();
    let (complete_request, release) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        // The old stream can report a broken pipe when sending the late response.
        let _ = server.serve_one(&mut DelayedIdentity { seen, release });
        server.serve_one(&mut SmokeHandler::demo()).unwrap();
    });
    let mut client = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    let error = client
        .identity_until(Instant::now() + Duration::from_millis(500))
        .unwrap_err();
    assert!(matches!(error, IpcError::Io(ref error)
        if error.kind() == std::io::ErrorKind::TimedOut));
    request_received
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    complete_request.send(()).unwrap();

    let error = client.identity().unwrap_err();
    assert!(matches!(error, IpcError::Io(ref error)
        if error.kind() == std::io::ErrorKind::NotConnected));
    assert!(error.is_retryable_transport());

    let mut fresh = GalleryClient::connect(Some(&endpoint), &secret).unwrap();
    assert_eq!(fresh.identity().unwrap().account, "smoke-account-tato-001");
    drop(fresh);
    server.join().unwrap();
}
