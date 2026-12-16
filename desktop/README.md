# Native PC Gallery Lite (`desktop/`)

Windows + Linux Rust workspace for the native Gallery Lite port. Visual and
navigation contracts come from the Android [`DESIGN.md`](../DESIGN.md)—this is
not a redesign. The gallery process stays offline; connectors are separate
binaries.

| Crate | Binary | Role |
| --- | --- | --- |
| `gallery-core` | (lib) | DESIGN.md tokens, SQLCipher catalog, AES-256-GCM vault, PIN/passphrase key wrap |
| `gallery-ui` | `gallery` | egui/eframe shell + PIN unlock, rail nav, source picker, empty states, local viewport stubs |
| `gallery-ipc` | (lib) + `smoke_client` example | Length-prefixed IPC over UDS (Linux) / named pipes (Windows); mutual auth; capability negotiation |
| `connector-tato` | `connector-tato` | Separate process; `--ipc-smoke` serves fake Tato data over IPC (no network / no tatotalk yet) |

## Vault / crypto

- **SQLCipher** (`rusqlite` + bundled SQLCipher / vendored OpenSSL) for `library.db`
- **AES-256-GCM** chunk files under `chunks/` (128 KiB plaintext max; Android `ChunkCipher` layout: 12-byte nonce + ciphertext + tag; AAD = chunk id)
- Random 32-byte **master key**, wrapped with PIN (**PBKDF2-HMAC-SHA256**, 210k iters) and optional passphrase (**Argon2id**)
- Decrypt **streaming in RAM** by block — ciphertext `.part` files only; **no plaintext temp files**

Default vault path:

- Windows: `%LOCALAPPDATA%\GalleryLite\vault`
- Linux: `~/.local/share/gallery-lite/vault`
- Override: set `GALLERY_VAULT` to a directory

## Build

Requires Rust 1.85+ (stable), plus a C toolchain / CMake / Perl (SQLCipher + OpenSSL build).
On Linux, also install the usual egui/winit system packages (X11/Wayland + `libxcb`).

```sh
cd desktop
cargo test --workspace
cargo build -p gallery-ui -p connector-tato
```

Release:

```sh
cargo build --release -p gallery-ui -p connector-tato
```

## IPC smoke (Windows)

No network — framed messages over a named pipe with a shared install secret.

```powershell
cd desktop

# 64 hex chars (32 bytes). Keep this private; later it lives in the vault.
$env:GALLERY_IPC_SECRET = -join ((1..32) | ForEach-Object { "{0:x2}" -f (Get-Random -Max 256) })
# Optional override; default is \\.\pipe\gallery-lite-connector
$env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-smoke"

# Terminal 1 — connector stub server (fake identity / capabilities / channels)
cargo run -p connector-tato -- --ipc-smoke

# Terminal 2 — gallery-side client (same env vars)
cargo run -p gallery-ipc --example smoke_client
```

Expect `smoke OK` and two demo channels. Wrong `GALLERY_IPC_SECRET` must fail auth.

## UI smoke (Windows)

```powershell
cd desktop
cargo run -p gallery-ui
```

1. Optional portable vault: `$env:GALLERY_VAULT="D:\tmp\gallery-vault"`.
2. On first launch, enter a PIN and click **Create vault**.
3. Confirm the **rail** (wide window) shows Library / Saved / Downloads / Sources in that order with DESIGN colors (dark green surface `#141715`, accent `#BDC9A4`).
4. Library empty state → **Import local files** → paste a file path → **Import into vault** (ciphertext only under `chunks\`).
5. Open the source chip (**On this device ▾**) → source picker lists Tato / Telegram / On this device (PC-only; not phone sync).
6. Visit **Saved**, **Downloads**, **Sources** empty states; Sources row actions stay local.
7. Click **Lock**, relaunch, enter the same PIN → **Unlock**; a wrong PIN shows “Incorrect PIN”.

Or after a release build, run `target\release\gallery.exe`. See
[packaging/windows-portable.md](packaging/windows-portable.md) for the portable
zip recipe.

## Run (Linux)

```sh
cd desktop
cargo run -p gallery-ui
```

### IPC smoke (Linux)

```sh
cd desktop
export GALLERY_IPC_SECRET="$(openssl rand -hex 32)"
export GALLERY_IPC_ENDPOINT="/tmp/gallery-lite-smoke.sock"
cargo run -p connector-tato -- --ipc-smoke &
sleep 0.3
cargo run -p gallery-ipc --example smoke_client
```

## No-network check

Gallery crates must not link HTTP/MTProto stacks:

```sh
./scripts/check-gallery-no-network.sh
```

CI runs the same script on Linux and Windows. `eframe`/`egui-winit` still
enable the optional `links` feature (`webbrowser`), which only hands URLs to
the OS browser—it is not an in-process HTTP or MTProto client. OS firewall
rules for `gallery.exe` remain the hard isolation backstop in later phases.
