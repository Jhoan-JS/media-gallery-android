# Native PC Gallery Lite (`desktop/`)

Windows + Linux Rust workspace for the native Gallery Lite port. Visual and
navigation contracts come from the Android [`DESIGN.md`](../DESIGN.md)—this is
not a redesign. The gallery process stays offline; connectors are separate
binaries.

Agents / Codex picking up UI work: see [`AGENTS.md`](AGENTS.md).

| Crate | Binary | Role |
| --- | --- | --- |
| `gallery-core` | (lib) | DESIGN.md tokens, SQLCipher catalog, AES-256-GCM vault, PIN/passphrase key wrap |
| `gallery-ui` | `gallery` | egui/eframe shell + PIN/strict unlock, session lock, MediaCache, Downloads, Sources → Connect Tato |
| `gallery-ipc` | (lib) + `smoke_client` example | Length-prefixed IPC over UDS (Linux) / named pipes (Windows); mutual auth; auto IPC secret pairing |
| `connector-tato` | `connector-tato` | Separate networked process; **embeds** tatotalk-cli; AuthKey + MTProto stay here |

## Thumbs / chunks / playback

Lite `MediaCache` + `BufferedMediaSource` live in `gallery-core` (Android Lite parity):

- Thumb fetch over IPC → AES-GCM vault (`thumb/{channel}/{id}/{revision}`), decoded **async** (JPEG + PNG)
- Aligned **128 KiB** chunks / protocol-2 ranges (`media/{cacheKey}/{index}`)
- Viewer **prepare** waits for chunk 0 only; seek/play call `read_at` for on-demand ranges
- Progressive **H.264/MP4** decode (OpenH264) over those reads — Play / scrub / cancel on leave
- Decrypt **in RAM** per chunk — **no plaintext temp files**, **no full-file prefetch** before play
- **Save offline** is the only path that walks every chunk into the vault
- Revisions isolate cache keys the same way Android `Item.cacheKey()` / `Source` do
- Connect / thumbs / viewer / download steps run off the egui thread so the shell stays responsive

Gallery stays offline; only `connector-tato` dials out. Build needs **nasm** + a C++ toolchain
(OpenH264 `source` feature) in addition to the SQLCipher deps.

## Downloads / resume

Offline queue mirrors Android Lite `DownloadService` / Downloads tab:

- Enqueue from the viewer (**Save offline**)
- Chunk-aligned progress (128 KiB); pause / cancel / resume / prioritize
- Resume after unlock (interrupted `running` → `queued`)
- Bytes only via connector IPC → AES-GCM vault writes; **no plaintext temps**
- On complete: `media.offline=1` and the queue row is removed

## Vault / crypto

- **SQLCipher** (`rusqlite` + bundled SQLCipher / vendored OpenSSL) for `library.db`
- **AES-256-GCM** chunk files under `chunks/` (128 KiB plaintext max; Android `ChunkCipher` layout: 12-byte nonce + ciphertext + tag; AAD = chunk id)
- Random 32-byte **master key**, wrapped with PIN (**PBKDF2-HMAC-SHA256**, 210k iters) and optional **strict** passphrase (**Argon2id**, ≥20 chars)
- Decrypt **streaming in RAM** by block — ciphertext `.part` files only; **no plaintext temp files**

### Session lock · strict mode

- **Settings** (rail): lock on minimize; idle lock (minutes, `0` = off). Locking drops the vault master key from RAM.
- **Strict mode**: separate passphrase wrap; unlock UI accepts **passphrase only** (no PIN bypass). Disable requires confirming the passphrase. **There is no recovery** for a forgotten strict passphrase.
- Prefs: `session_lock.json` next to the vault (UX only — not key material).

### Auto IPC secret

Gallery and `connector-tato` share a per-install secret without manual `$env`:

1. `GALLERY_IPC_SECRET` (64 hex) if set — CI / override
2. Else load-or-create `%LOCALAPPDATA%\GalleryLite\ipc.secret` (Windows) / `~/.local/share/gallery-lite/ipc.secret` (Linux), or `{GALLERY_VAULT}/ipc.secret`
3. Optional path override: `GALLERY_IPC_SECRET_FILE`

### Network isolation (OS)

See [packaging/network-isolation.md](packaging/network-isolation.md):

- Linux: `PrivateNetwork=yes` / `scripts/isolate-gallery-linux.sh` (`unshare -n`)
- Windows: `scripts/isolate-gallery-windows.ps1` (outbound firewall block for `gallery.exe`)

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

## connector-tato (embedded tatotalk-cli)

`connector-tato` is the **only** process that may dial Tato DCs or open `authkey.bin`.
It links [tatotalk-cli](https://github.com/Jhoan-JS/tatotalk-cli) as a Cargo git
dependency (not a PATH spawn). The gallery binary talks **only** over gallery-ipc
(UDS / named pipe) and never reads AuthKey or links MTProto/network crates.

| IPC op | CLI mapping (as far as CLI supports) |
| --- | --- |
| `identity` | `status` / `users.getUsers` → opaque `tato:user_<id>` |
| `capabilities` | protocol 2, `max_range` 128 KiB (one `rpc_block`; hex IPC stays ≤ ~1 MiB frames), `rpc_block` 128 KiB |
| `channels` | `dialogs` → `{ptype}_{id}`, title, optional `peer_key` |
| `page` | `history` media rows; cursor = older `real_id` |
| `thumb` / `range` | `upload.getFile` byte window streamed over IPC (hex); **no** plaintext path handed to gallery |

### AuthKey paths (connector-only)

Load order (same as tatotalk-cli):

1. `$TATOTALK_HOME/authkey.bin` (or `$POTATO_CLI_HOME`)
2. Windows: `%APPDATA%\tatotalk-cli\authkey.bin` · Linux: `$XDG_DATA_HOME/tatotalk-cli` else `~/.local/share/tatotalk-cli/authkey.bin`
3. Windows lab fallback: `%LOCALAPPDATA%\tatotalk-lab\authkey.bin`

```powershell
cargo run -p connector-tato -- --authkey-check
```

## IPC mock smoke (CI / no AuthKey)

No AuthKey and no DC traffic — fixture handler answers identity / capabilities /
channels / page / thumb / range. **IPC secret is auto-paired** (no manual env).

```powershell
cd desktop
$env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-smoke"
# Optional CI override only:
# $env:GALLERY_IPC_SECRET = -join ((1..32) | ForEach-Object { "{0:x2}" -f (Get-Random -Max 256) })

# Terminal 1 — mock connector (creates/loads ipc.secret automatically)
cargo run -p connector-tato -- --mock

# Terminal 2 — gallery-side client (same endpoint; same auto secret)
cargo run -p gallery-ipc --example smoke_client
```

Expect `smoke OK`, two demo channels, and mock page/thumb/range counts.
A wrong `GALLERY_IPC_SECRET` override must fail auth. (`--ipc-smoke` ≡ `--mock`.)

### Linux mock

```sh
cd desktop
export GALLERY_IPC_ENDPOINT="/tmp/gallery-lite-smoke.sock"
cargo run -p connector-tato -- --mock &
sleep 0.3
cargo run -p gallery-ipc --example smoke_client
```

## Windows live smoke (optional AuthKey)

Requires a real 256-byte AuthKey from a signed-in Tato/Potato desktop session.
**Optional** — CI uses `--mock` when no secrets are present.

1. On Windows, sign in to **Tato Talk** / **Potato Desktop**.
2. From a checkout of [tatotalk-cli](https://github.com/Jhoan-JS/tatotalk-cli):

   ```powershell
   python scripts/extract-authkey.py --save
   # writes %APPDATA%\tatotalk-cli\authkey.bin (owner-only ACL)
   ```

3. Confirm the connector sees it (never prints key bytes):

   ```powershell
   cd desktop
   cargo run -p connector-tato -- --authkey-check
   ```

4. Start the live connector and gallery-side client (secret auto-pairs):

   ```powershell
   $env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-tato"
   # optional: $env:TATOTALK_HOME = "D:\path\to\tatotalk-data"

   # Terminal 1
   cargo run -p connector-tato -- --serve

   # Terminal 2 (same endpoint)
   cargo run -p gallery-ipc --example smoke_client
   ```

5. Run the gallery UI (same endpoint; auto IPC secret — gallery never opens
   `TATOTALK_HOME` or `authkey.bin`):

   ```powershell
   cargo run -p gallery-ui
   ```

   Unlock vault → **Sources** → **Connect Tato** → Library grid shows thumbs →
   open an item for decrypt-in-RAM playback. Or use `--mock` instead of `--serve`
   when no AuthKey is available (see below).

If `--serve` fails with missing AuthKey or `SESSION_REVOKED`, try another key
candidate (`extract-authkey.py --save --index N`) or set `TATOTALK_HOME`.

## Windows smoke (video decode + DESIGN.md UI + lock/strict)

Two terminals; **no manual secret** (auto file under `%LOCALAPPDATA%\GalleryLite\`).
Goal: real H.264 decode/playback from progressive 128 KiB chunks, UI matches DESIGN.md
tokens (rail / Library / full viewer), lock/strict still work, no plaintext temps.

**Build note:** first `cargo build` compiles OpenH264 (needs **nasm** + MSVC C++). SQLCipher
deps unchanged.

```powershell
cd desktop
$env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-thumbs"
$env:GALLERY_VAULT = "D:\tmp\gallery-vault-video"   # optional portable vault

# Terminal 1 — pick ONE:
cargo run -p connector-tato -- --mock          # no AuthKey / CI
# cargo run -p connector-tato -- --serve       # real AuthKey (after --authkey-check)

# Terminal 2
cargo run -p gallery-ui
```

1. Create vault with a PIN (optionally enable strict passphrase ≥20 chars on create).
2. Wide window: **rail** shows Library / Saved / Downloads / Sources (selected = `#303A29`); titles 24 sp.
3. **Settings** → lock on minimize / idle → **Save lock options** (optional strict enable).
4. **Sources** → **Connect Tato** (auto secret; UI stays interactive while sync runs).
5. Library: mock shows **demo.jpg**, **demo.png**, and **demo-stream.mp4**; thumbnails load asynchronously. Search for `demo`, select **Filters → Videos only → Done**, then clear the filter to see images again.
6. Open **demo.png** → viewer shows the decoded image.
7. Open **demo-stream.mp4** → first decoded frame appears quickly; vault has only the chunks touched so far (`*.gcm`). Use **Play** / scrubber / **Restart**; **Back** or **Esc** cancels decode and restores the grid. Confirm motion (not a still poster-only stub).
8. **Save offline** in the viewer → Downloads shows the queue, progress and controls.
9. Confirm `chunks\` under the vault contains only `*.gcm` / `*.part` (no plaintext `.mp4`).
10. Minimize or click **Lock** → vault key cleared; unlock again (PIN or strict passphrase).
11. (Admin, optional) `.\scripts\isolate-gallery-windows.ps1 -GalleryExe path\to\gallery.exe`.

## Windows downloads smoke (AuthKey **or** mock)

Same two-terminal setup as above (keep connector running; secret stays auto-paired).

1. **Sources** → **Connect Tato** → open a Library tile.
2. In the viewer click **Save offline** → rail **Downloads** shows the queue row with % / size.
3. **Pause** / **Resume** (or **Pause all** / **Resume all**); progress stays on a 128 KiB boundary.
4. Optional: **Cancel** discards partial `*.gcm` for that item; completed items leave the queue and stay offline in the vault.
5. **Lock**, unlock (PIN or strict passphrase) — interrupted work resumes (`running` demoted to `queued`).
6. Confirm vault `chunks\` still has only `*.gcm` / `*.part` (no plaintext media files).

Or after a release build, run `target\release\gallery.exe`. See
[packaging/windows-portable.md](packaging/windows-portable.md) and
[packaging/network-isolation.md](packaging/network-isolation.md).

## Run (Linux)

```sh
cd desktop
cargo run -p gallery-ui
```

## No-network check

Gallery crates must not link HTTP/MTProto stacks (including `tatotalk-cli`):

```sh
./scripts/check-gallery-no-network.sh
```

CI runs the same script on Linux and Windows. `eframe`/`egui-winit` still
enable the optional `links` feature (`webbrowser`), which only hands URLs to
the OS browser—it is not an in-process HTTP or MTProto client. OS firewall /
`PrivateNetwork` isolation is documented in
[packaging/network-isolation.md](packaging/network-isolation.md).
Networking belongs only in `connector-*` binaries.
