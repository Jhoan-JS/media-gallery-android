//! Tato connector process.
//!
//! Phase IPC: `--ipc-smoke` serves fake identity/capabilities/channels over the
//! framed local IPC (UDS / named pipe). No network and no tatotalk-cli yet.
//! Embedding tatotalk-cli (AuthKey + MTProto) comes in a later phase and stays
//! out of the gallery binary.

use gallery_ipc::{
    Capabilities, ConnectorServer, InstallSecret, SmokeHandler, PROTOCOL_VERSION,
};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    if env::args().any(|a| a == "--ipc-smoke") {
        return run_ipc_smoke();
    }

    let caps = Capabilities::default();
    println!("connector-tato stub");
    println!("  gallery IPC protocol: {PROTOCOL_VERSION}");
    println!(
        "  advertised capabilities (unused until --ipc-smoke): protocol={}, max_range={}, rpc_block={}",
        caps.protocol, caps.max_range, caps.rpc_block
    );
    println!("  tatotalk-cli is not embedded yet; this process does not dial out.");
    println!("  Gallery must never link this connector or any MTProto crate.");
    println!();
    println!("IPC smoke server:");
    println!("  set GALLERY_IPC_SECRET to 64 hex chars (openssl rand -hex 32)");
    println!("  optional GALLERY_IPC_ENDPOINT (UDS path or \\\\.\\pipe\\name)");
    println!("  then: connector-tato --ipc-smoke");
    ExitCode::SUCCESS
}

fn run_ipc_smoke() -> ExitCode {
    let secret_hex = match env::var("GALLERY_IPC_SECRET") {
        Ok(s) if !s.is_empty() => s,
        _ => {
            eprintln!("GALLERY_IPC_SECRET (64 hex chars) is required for --ipc-smoke");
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

    let mut server = match ConnectorServer::bind(endpoint.as_deref(), secret) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bind failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("connector-tato IPC smoke server listening");
    println!("  endpoint: {}", server.endpoint());
    println!("  serving fake Tato identity/capabilities/channels (no network)");

    let mut handler = SmokeHandler::demo();
    // Serve a single gallery client session (smoke), then exit.
    match server.serve_one(&mut handler) {
        Ok(()) => {
            println!("session closed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("session error: {e}");
            ExitCode::FAILURE
        }
    }
}
