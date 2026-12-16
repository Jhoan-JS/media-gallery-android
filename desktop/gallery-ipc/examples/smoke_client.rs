//! Gallery-side smoke client: mutual auth + identity / capabilities / channels.
//!
//! ```text
//! # terminal 1
//! export GALLERY_IPC_SECRET=$(openssl rand -hex 32)
//! export GALLERY_IPC_ENDPOINT=/tmp/gallery-lite-smoke.sock   # or omit for default
//! cargo run -p connector-tato -- --ipc-smoke
//!
//! # terminal 2 (same env)
//! cargo run -p gallery-ipc --example smoke_client
//! ```
//!
//! Windows (PowerShell): see `desktop/README.md`.

use gallery_ipc::{GalleryClient, InstallSecret};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let secret_hex = match env::var("GALLERY_IPC_SECRET") {
        Ok(s) if !s.is_empty() => s,
        _ => {
            eprintln!("GALLERY_IPC_SECRET (64 hex chars) is required");
            return ExitCode::FAILURE;
        }
    };
    let secret = match InstallSecret::from_hex(&secret_hex) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bad secret: {e}");
            return ExitCode::FAILURE;
        }
    };
    let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();

    println!("gallery-ipc smoke client");
    println!(
        "  endpoint: {}",
        endpoint
            .as_deref()
            .unwrap_or("(default / GALLERY_IPC_ENDPOINT)")
    );

    let mut client = match GalleryClient::connect(endpoint.as_deref(), &secret) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("connect/auth failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    let caps = client.capabilities().clone();
    println!(
        "  negotiated caps: protocol={}, max_range={}, rpc_block={}",
        caps.protocol, caps.max_range, caps.rpc_block
    );

    let identity = match client.identity() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("identity failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("  identity.account = {}", identity.account);

    let remote_caps = match client.query_capabilities(&identity.account) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capabilities failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "  capabilities: protocol={}, max_range={}, rpc_block={}",
        remote_caps.protocol, remote_caps.max_range, remote_caps.rpc_block
    );

    let channels = match client.channels(&identity.account) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("channels failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("  channels ({}):", channels.len());
    for ch in &channels {
        println!(
            "    - {} | {}{}",
            ch.id,
            ch.title,
            ch.peer_key
                .as_ref()
                .map(|p| format!(" (peer_key={p})"))
                .unwrap_or_default()
        );
    }

    if let Some(ch) = channels.first() {
        match client.page(&identity.account, &ch.id, None, Some(50)) {
            Ok(page) => {
                println!("  page items: {}", page.items.len());
                if let Some(row) = page.items.first() {
                    match client.thumb(
                        &identity.account,
                        &row.channel,
                        &row.id,
                        &row.revision,
                    ) {
                        Ok(bytes) => println!("  thumb bytes: {}", bytes.len()),
                        Err(e) => println!("  thumb skipped: {e}"),
                    }
                    let length = row.size.min(u64::from(gallery_core::CHUNK_BYTES)) as u32;
                    match client.range(
                        &identity.account,
                        &row.channel,
                        &row.id,
                        &row.revision,
                        0,
                        length,
                    ) {
                        Ok(bytes) => println!("  range bytes: {} (aligned request {length})", bytes.len()),
                        Err(e) => println!("  range skipped: {e}"),
                    }
                }
            }
            Err(e) => println!("  page skipped: {e}"),
        }
    }

    println!("smoke OK");
    ExitCode::SUCCESS
}
