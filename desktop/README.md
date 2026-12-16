# Native PC Gallery Lite (`desktop/`)

Windows + Linux Rust workspace for the native Gallery Lite port. Visual and
navigation contracts come from the Android [`DESIGN.md`](../DESIGN.md)—this is
not a redesign. The gallery process stays offline; connectors are separate
binaries.

| Crate | Binary | Role |
| --- | --- | --- |
| `gallery-core` | (lib) | DESIGN.md tokens, SQLCipher catalog, AES-256-GCM vault, PIN/passphrase key wrap |
| `gallery-ui` | `gallery` | egui/eframe shell + PIN unlock (Library / Saved / Downloads / Sources) |
| `gallery-ipc` | (lib) | Framed IPC message stubs (UDS / named pipes later) |
| `connector-tato` | `connector-tato` | Stub process; tatotalk-cli embed comes later |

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

## Run (Windows smoke test)

```powershell
cd desktop
cargo run -p gallery-ui
# optional stub:
cargo run -p connector-tato
```

1. On first launch, enter a PIN and click **Create vault**.
2. The shell should open with “Vault unlocked”.
3. Quit, relaunch, enter the same PIN → **Unlock**; a wrong PIN shows “Incorrect PIN”.
4. Optional: `$env:GALLERY_VAULT="D:\tmp\gallery-vault"` for a portable test folder.

Or after a release build, run `target\release\gallery.exe`. See
[packaging/windows-portable.md](packaging/windows-portable.md) for the portable
zip recipe.

## Run (Linux)

```sh
cd desktop
cargo run -p gallery-ui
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
