//! Tato connector — separate networked process.
//!
//! Embeds `tatotalk-cli` (AuthKey + MTProto). Speaks only gallery-ipc to the
//! gallery binary; the gallery never reads AuthKey or links MTProto/network.
//!
//! Modes:
//! - `--mock` / `--ipc-smoke` — fixture server (CI / no secrets)
//! - `--serve` — live AuthKey-backed server (optional real smoke)
//! - (default) print usage + AuthKey search paths

mod authkey;
mod media_loc;
mod tato;

use gallery_ipc::{
    default_secret_path, resolve_install_secret, Capabilities, ConnectorServer, InstallSecret,
    IpcError, SmokeHandler, PROTOCOL_VERSION,
};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--mock" || a == "--ipc-smoke") {
        return run_mock();
    }
    if args.iter().any(|a| a == "--serve") {
        return run_serve();
    }
    if args.iter().any(|a| a == "--authkey-check") {
        return run_authkey_check();
    }

    print_help();
    ExitCode::SUCCESS
}

fn print_help() {
    let caps = Capabilities::default();
    println!("connector-tato — TatoTalk bridge for Gallery Lite (separate process)");
    println!("  gallery IPC protocol: {PROTOCOL_VERSION}");
    println!(
        "  capabilities: protocol={}, max_range={}, rpc_block={}",
        caps.protocol, caps.max_range, caps.rpc_block
    );
    println!();
    println!("Usage:");
    println!("  connector-tato --mock|--ipc-smoke   fixture IPC (no AuthKey / no network)");
    println!("  connector-tato --serve              live IPC using AuthKey + embedded tatotalk-cli");
    println!("  connector-tato --authkey-check      print AuthKey search paths (no key bytes)");
    println!();
    println!("Env:");
    println!("  GALLERY_IPC_SECRET      optional override (64 hex chars)");
    println!("  GALLERY_IPC_SECRET_FILE optional path (default: auto-managed pairing file)");
    println!("  GALLERY_IPC_ENDPOINT    optional UDS path or \\\\.\\pipe\\name");
    println!("  TATOTALK_HOME           optional data dir containing authkey.bin");
    println!();
    println!("IPC secret (auto):");
    println!("  First run generates and stores a shared secret at:");
    println!("  {}", default_secret_path().display());
    println!("  Gallery and connector both load/create that file — no manual $env needed.");
    println!();
    println!("AuthKey load order (connector-only; gallery never opens these):");
    println!("  {}", authkey::describe_search());
    println!();
    println!("Windows AuthKey extract (once, while desktop signed in):");
    println!("  python <tatotalk-cli>/scripts/extract-authkey.py --save");
    println!("  then set TATOTALK_HOME or use %APPDATA%\\tatotalk-cli\\authkey.bin");
}

fn require_secret() -> Result<InstallSecret, ExitCode> {
    resolve_install_secret().map_err(|e| {
        eprintln!("IPC secret: {e}");
        ExitCode::FAILURE
    })
}

fn run_mock() -> ExitCode {
    let secret = match require_secret() {
        Ok(s) => s,
        Err(c) => return c,
    };
    let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();
    let mut server = match ConnectorServer::bind(endpoint.as_deref(), secret) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bind failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("connector-tato mock IPC server listening");
    println!("  endpoint: {}", server.endpoint());
    println!("  serving fixture identity/capabilities/channels/page/thumb/range (no network)");
    println!("  accepting sessions until killed (gallery may reconnect for thumbs/chunks)");

    let mut handler = SmokeHandler::demo();
    loop {
        match server.serve_one(&mut handler) {
            Ok(()) => println!("session closed; waiting for next gallery client"),
            // Oversized frames are answered as RPC errors inside serve_one; if
            // one still escapes, keep the process alive for the next client.
            Err(IpcError::FrameTooLarge) => {
                eprintln!("session warning: oversized frame rejected; waiting for next gallery client");
            }
            Err(e) => {
                eprintln!("session error: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

fn run_serve() -> ExitCode {
    let secret = match require_secret() {
        Ok(s) => s,
        Err(c) => return c,
    };

    if !authkey::authkey_present() {
        eprintln!("AuthKey not found ({})", authkey::describe_search());
        eprintln!("Extract on Windows: python scripts/extract-authkey.py --save");
        eprintln!("Or set TATOTALK_HOME to a directory with a 256-byte authkey.bin");
        eprintln!("For CI without secrets: connector-tato --mock");
        return ExitCode::FAILURE;
    }

    println!("connecting with embedded tatotalk-cli…");
    let mut handler = match tato::TatoHandler::connect(25) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("MTProto connect failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("  identity.account = {}", handler.account());

    let endpoint = env::var("GALLERY_IPC_ENDPOINT").ok();
    let mut server = match ConnectorServer::bind(endpoint.as_deref(), secret) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bind failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("connector-tato live IPC server listening");
    println!("  endpoint: {}", server.endpoint());
    println!("  gallery talks over IPC only; AuthKey stays in this process");

    // Serve sessions until a fatal bind/session error.
    loop {
        match server.serve_one(&mut handler) {
            Ok(()) => println!("session closed; waiting for next gallery client"),
            Err(IpcError::FrameTooLarge) => {
                eprintln!("session warning: oversized frame rejected; waiting for next gallery client");
            }
            Err(e) => {
                eprintln!("session error: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

fn run_authkey_check() -> ExitCode {
    println!("AuthKey search ({})", authkey::describe_search());
    if authkey::authkey_present() {
        println!("status: present (256-byte file found; bytes not printed)");
        ExitCode::SUCCESS
    } else {
        println!("status: missing");
        ExitCode::FAILURE
    }
}
