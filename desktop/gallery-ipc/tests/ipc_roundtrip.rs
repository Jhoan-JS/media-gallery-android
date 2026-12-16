//! End-to-end framed IPC: auth success, auth failure, identity/channels.

use gallery_ipc::{
    ConnectorServer, GalleryClient, InstallSecret, SmokeHandler, MAX_FRAME_BYTES,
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
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "1001");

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
