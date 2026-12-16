//! End-to-end framed IPC: auth success, auth failure, identity/channels,
//! frame-size limits / chunked ranges.

use gallery_ipc::{
    max_ipc_binary_bytes, Capabilities, ChannelInfo, ConnectorHandler, ConnectorServer,
    GalleryClient, Identity, InstallSecret, IpcError, Request, Response, Result, SmokeHandler,
    MAX_FRAME_BYTES, PREFERRED_MAX_FRAME_BYTES,
};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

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
        .thumb(
            &id.account,
            "ch-demo-1",
            "1001",
            "rev-demo-1001",
        )
        .unwrap();
    assert_eq!(thumb, gallery_ipc::DEMO_JPEG);

    let length = page.items[0].size as u32;
    let range = client
        .range(
            &id.account,
            "ch-demo-1",
            "1001",
            "rev-demo-1001",
            0,
            length,
        )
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
        srv.serve_one(&mut handler).expect("session must survive oversized response");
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
