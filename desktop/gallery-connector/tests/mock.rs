use gallery_ipc::{GalleryClient, InstallSecret};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

struct MockProcess(Child);

impl Drop for MockProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn mock_serves_media_while_another_session_is_open() {
    let nonce = format!(
        "gallery-concurrent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    #[cfg(windows)]
    let endpoint = format!(r"\\.\pipe\{nonce}");
    #[cfg(unix)]
    let endpoint = std::env::temp_dir()
        .join(format!("{nonce}.sock"))
        .to_string_lossy()
        .into_owned();

    let mut command = Command::new(env!("CARGO_BIN_EXE_gallery-connector"));
    command
        .arg("--mock")
        .env("GALLERY_IPC_ENDPOINT", &endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let secret = Arc::new(InstallSecret::generate());
    let process = MockProcess(
        command
            .env("GALLERY_IPC_SECRET", secret.to_hex())
            .spawn()
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut first = loop {
        match GalleryClient::connect_until(Some(&endpoint), &secret, deadline, None) {
            Ok(client) => break client,
            Err(error) if error.is_retryable_transport() && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(30));
            }
            Err(error) => panic!("mock failed to start: {error}"),
        }
    };
    let account = first.identity().unwrap().account;

    let second_deadline = Instant::now() + Duration::from_secs(2);
    let mut second =
        GalleryClient::connect_until(Some(&endpoint), &secret, second_deadline, None).unwrap();
    assert_eq!(
        second.identity_until(second_deadline).unwrap().account,
        account
    );
    let channels = first.channels(&account).unwrap();
    assert_eq!(channels.len(), 2);
    assert!(first.query_capabilities("unrelated-account").is_err());
    let page = second
        .page(&account, &channels[0].id, None, Some(50))
        .unwrap();
    let media = page
        .items
        .iter()
        .find(|row| row.mime == "video/mp4")
        .unwrap();
    let block = second
        .range(
            &account,
            &media.channel,
            &media.id,
            &media.revision,
            0,
            131_072,
        )
        .unwrap();
    assert_eq!(block.len(), 131_072);

    drop(process);
    #[cfg(unix)]
    let _ = std::fs::remove_file(endpoint);
}
