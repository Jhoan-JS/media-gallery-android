//! Gallery connector — separate networked process for Gallery Lite.
//!
//! Hosts source plugins behind one IPC surface (see [`sources`]). Tato is first;
//! Telegram plugs in later without renaming this binary again.
//!
//! **Rename note:** previously `connector-tato` / `connector-tato.exe`. That
//! target name is removed (clean rename, no alias).
//!
//! Modes:
//! - (default) / `--serve` — live AuthKey-backed Tato server (daily use)
//! - `--mock` / `--ipc-smoke` — fixture server (CI / no secrets)
//! - `--authkey-check` — print AuthKey search paths (no key bytes)

mod sources;

use gallery_ipc::{
    default_endpoint, default_secret_path, resolve_install_secret, Capabilities, ConnectorServer,
    InstallSecret, IpcError, SmokeHandler, PROTOCOL_VERSION,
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
    if args.iter().any(|a| a == "--authkey-check") {
        return run_authkey_check();
    }
    // Default and `--serve`: live Tato (daily path when gallery spawns us).
    if args.len() == 1 || args.iter().any(|a| a == "--serve") {
        return run_serve();
    }

    eprintln!("unknown arguments: {:?}", &args[1..]);
    print_help();
    ExitCode::FAILURE
}

fn print_help() {
    let caps = Capabilities::default();
    println!("gallery-connector — Gallery Lite networked sources (separate process)");
    println!("  was: connector-tato (target renamed; no alias)");
    println!("  gallery IPC protocol: {PROTOCOL_VERSION}");
    println!(
        "  capabilities: protocol={}, max_range={}, rpc_block={}",
        caps.protocol, caps.max_range, caps.rpc_block
    );
    println!("  sources: tato (live); telegram (later)");
    println!();
    println!("Usage:");
    println!("  gallery-connector                 live Tato IPC (default; AuthKey + embedded tatotalk-cli)");
    println!("  gallery-connector --serve         same as default");
    println!("  gallery-connector --mock|--ipc-smoke   fixture IPC (no AuthKey / no network)");
    println!("  gallery-connector --authkey-check print AuthKey search paths (no key bytes)");
    println!();
    println!("Env:");
    println!("  GALLERY_IPC_SECRET      optional override (64 hex chars)");
    println!("  GALLERY_IPC_SECRET_FILE optional path (default: auto-managed pairing file)");
    println!("  GALLERY_IPC_ENDPOINT    optional; default Windows \\\\.\\pipe\\gallery-lite,");
    println!("                          Linux /tmp/gallery-lite.sock");
    println!("  TATOTALK_HOME           optional data dir containing authkey.bin");
    println!();
    println!("Default endpoint (when GALLERY_IPC_ENDPOINT unset): {}", default_endpoint());
    println!();
    println!("IPC secret (auto):");
    println!("  First run generates and stores a shared secret at:");
    println!("  {}", default_secret_path().display());
    println!("  Gallery and connector both load/create that file — no manual $env needed.");
    println!();
    println!("AuthKey load order (connector-only; gallery never opens these):");
    println!("  {}", sources::authkey::describe_search());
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

    println!("gallery-connector mock IPC server listening");
    println!("  endpoint: {}", server.endpoint());
    println!("  serving fixture identity/capabilities/channels/page/thumb/range (no network)");
    println!("  accepting sessions until killed (gallery may reconnect for thumbs/chunks)");

    let mut handler = SmokeHandler::demo();
    loop {
        match server.serve_one(&mut handler) {
            Ok(()) => println!("session closed; waiting for next gallery client"),
            Err(e) if session_keep_listening(&e) => {
                eprintln!("session warning: {e}; waiting for next gallery client");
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

    if !sources::authkey::authkey_present() {
        eprintln!("AuthKey not found ({})", sources::authkey::describe_search());
        eprintln!("Extract on Windows: python scripts/extract-authkey.py --save");
        eprintln!("Or set TATOTALK_HOME to a directory with a 256-byte authkey.bin");
        eprintln!("For CI without secrets: gallery-connector --mock");
        return ExitCode::FAILURE;
    }

    println!("connecting Tato with embedded tatotalk-cli…");
    let mut handler = match sources::tato::TatoHandler::connect(25) {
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

    println!("gallery-connector live IPC server listening (source: tato)");
    println!("  endpoint: {}", server.endpoint());
    println!("  gallery talks over IPC only; AuthKey stays in this process");

    // Serve sessions until a fatal bind/session error. Probe connect/drop,
    // auth mismatches, and incomplete frames must not kill the process —
    // gallery Connect / Update reconnects often.
    loop {
        match server.serve_one(&mut handler) {
            Ok(()) => println!("session closed; waiting for next gallery client"),
            Err(e) if session_keep_listening(&e) => {
                eprintln!("session warning: {e}; waiting for next gallery client");
            }
            Err(e) => {
                eprintln!("session error: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

/// Gallery may probe (connect + drop), use a mismatched secret once, or tear
/// down mid-handshake. Keep listening so Connect/Update can retry.
fn session_keep_listening(err: &IpcError) -> bool {
    match err {
        IpcError::FrameTooLarge
        | IpcError::Incomplete
        | IpcError::AuthFailed
        | IpcError::ProtocolMismatch { .. } => true,
        IpcError::Io(e) => matches!(
            e.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        ),
        _ => false,
    }
}

fn run_authkey_check() -> ExitCode {
    println!("AuthKey search ({})", sources::authkey::describe_search());
    if sources::authkey::authkey_present() {
        println!("status: present (256-byte file found; bytes not printed)");
        ExitCode::SUCCESS
    } else {
        println!("status: missing");
        ExitCode::FAILURE
    }
}
