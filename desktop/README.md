# Native PC Gallery Lite (`desktop/`)

Windows + Linux Rust workspace for the native Gallery Lite port. Visual and
navigation contracts come from the Android [`DESIGN.md`](../DESIGN.md)—this is
not a redesign. The gallery process stays offline; connectors are a **separate**
process (`gallery-connector`).

Agents / Codex picking up UI work: see [`AGENTS.md`](AGENTS.md).

| Crate | Binary | Role |
| --- | --- | --- |
| `gallery-core` | (lib) | DESIGN.md tokens, SQLCipher catalog, AES-GCM vault, PIN/passphrase key wrap |
| `gallery-ui` | `gallery` | egui/eframe shell; may **spawn** `gallery-connector` (never embeds network) |
| `gallery-ipc` | (lib) + `smoke_client` example | Length-prefixed IPC over UDS (Linux) / named pipes (Windows); mutual auth; auto IPC secret |
| `gallery-connector` | `gallery-connector` | Networked process; Tato source today (embeds tatotalk-cli); Telegram later in the same binary |

**Rename:** `connector-tato` → `gallery-connector` (crate + binary). Old target name removed (no alias).

## Daily use (Windows cmd + PowerShell)

Normal path: build once, run **only** `gallery`. Defaults cover IPC + secret. On
**Sources → Connect Tato**, gallery reuses a live connector if one is already
listening; otherwise it starts `gallery-connector --serve` from next to
`gallery.exe`, `PATH`, or `GALLERY_CONNECTOR`. Gallery kills only a child **it**
started (never an externally started connector).

Default IPC when `GALLERY_IPC_ENDPOINT` is unset:

- Windows: `\\.\pipe\gallery-lite`
- Linux: `/tmp/gallery-lite.sock`

Auto `ipc.secret` pairing is unchanged (no manual secret for daily use).

### Example tree

```text
C:\Users\jmarte\Desktop\media-gallery-android\desktop
```

### PowerShell (recommended)

```powershell
cd C:\Users\jmarte\Desktop\media-gallery-android\desktop
cargo build -p gallery-ui -p gallery-connector
# Daily: one process — gallery brings up the connector with defaults
.\target\debug\gallery.exe
# Or release:
# cargo build --release -p gallery-ui -p gallery-connector
# .\target\release\gallery.exe
```

Unlock the vault → **Sources** → **Connect Tato**. Sync pulls **all** Tato
dialogs/channels and pages each until the Android Lite checkpoint (history or
incremental newer), keeping only `image/*` and `video/*`. Library **Update**
(and returning to Library) re-syncs so new channel clips appear. Live Tato needs
AuthKey visible to the connector (`gallery-connector --authkey-check`). Gallery
never opens `authkey.bin`.

### cmd.exe

```bat
cd /d C:\Users\jmarte\Desktop\media-gallery-android\desktop
cargo build -p gallery-ui -p gallery-connector
target\debug\gallery.exe
```

Optional overrides (not needed daily):

| Env | Purpose |
| --- | --- |
| `GALLERY_CONNECTOR` | Full path to `gallery-connector.exe` |
| `GALLERY_IPC_ENDPOINT` | Override default pipe / socket |
| `GALLERY_IPC_SECRET` / `GALLERY_IPC_SECRET_FILE` | CI / secret override |
| `GALLERY_VAULT` | Vault directory |
| `TATOTALK_HOME` | Connector-only AuthKey dir |

## Manual two-process / mock (CI)

For CI or when you want `--mock` (no AuthKey / no DC traffic), start the
connector yourself. Gallery will detect it and **will not** kill it on exit.

```powershell
cd C:\Users\jmarte\Desktop\media-gallery-android\desktop
# Optional smoke endpoint (otherwise both use the daily default):
# $env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-smoke"

# Terminal 1
cargo run -p gallery-connector -- --mock

# Terminal 2
cargo run -p gallery-ui
```

Linux mock:

```sh
cd desktop
# export GALLERY_IPC_ENDPOINT="/tmp/gallery-lite-smoke.sock"   # optional
cargo run -p gallery-connector -- --mock &
sleep 0.3
cargo run -p gallery-ui
# or: cargo run -p gallery-ipc --example smoke_client
```

## Thumbs / chunks / playback

Lite `MediaCache` + `BufferedMediaSource` live in `gallery-core` (Android Lite parity):

- Thumb fetch over IPC → AES-GCM vault (`thumb/{channel}/{id}/{revision}`), decoded **async** (JPEG + PNG)
- Aligned **128 KiB** chunks / protocol-2 ranges (`media/{cacheKey}/{index}`)
- The viewer uses one native audio/video player per open item. Play, pause, mute and seek stay in that session, including while video is playing.
- Windows uses Media Foundation. Linux uses GStreamer. Both read through a seekable source that reports the real file size and decrypts requested 128 KiB chunks in RAM. MP4 headers can be read at either end of the file.
- H.264/AAC and HEVC (hvc1 and hev1) depend on the codecs available on the OS. The viewer shows an error and offers Retry when opening or loading fails.
- A restart of the connector can be recovered on a cache miss. Playback, catalog sync, and download controls keep separate lifetimes. Media bytes stay encrypted on disk.

Gallery stays offline; only `gallery-connector` dials out. Build needs **nasm** + a C++ toolchain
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

Gallery and `gallery-connector` share a per-install secret without manual `$env`:

1. `GALLERY_IPC_SECRET` (64 hex) if set — CI / override
2. Else load-or-create `%LOCALAPPDATA%\GalleryLite\ipc.secret` (Windows) / `~/.local/share/gallery-lite/ipc.secret` (Linux), or `{GALLERY_VAULT}/ipc.secret`
3. Optional path override: `GALLERY_IPC_SECRET_FILE`

### Network isolation (OS)

See [packaging/network-isolation.md](packaging/network-isolation.md):

- Linux: `PrivateNetwork=yes` / `scripts/isolate-gallery-linux.sh` (`unshare -n`)
- Windows: `scripts/isolate-gallery-windows.ps1` (outbound firewall block for `gallery.exe`)

When using Linux `PrivateNetwork` / `unshare -n`, start `gallery-connector` in a
**normal** (networked) shell first — a child spawned from an isolated gallery
would inherit the empty netns. Windows firewall blocks only `gallery.exe`, so
spawned `gallery-connector.exe` stays unrestricted.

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
cargo build -p gallery-ui -p gallery-connector
```

Release:

```sh
cargo build --release -p gallery-ui -p gallery-connector
```

## gallery-connector (embedded tatotalk-cli for Tato)

`gallery-connector` is the **only** process that may dial Tato DCs or open
`authkey.bin`. It links [tatotalk-cli](https://github.com/Jhoan-JS/tatotalk-cli)
as a Cargo git dependency (not a PATH spawn of the CLI). Source plugins live
under `gallery-connector/src/sources/` (Tato first; Telegram later). The gallery
binary talks **only** over gallery-ipc and never reads AuthKey or links
MTProto/network crates.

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
cargo run -p gallery-connector -- --authkey-check
```

Default (no args) and `--serve` start the live Tato IPC server. `--mock` is CI/dev only.

## Windows live smoke (optional AuthKey) — sync + open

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
   cd C:\Users\jmarte\Desktop\media-gallery-android\desktop
   cargo run -p gallery-connector -- --authkey-check
   ```

4. Daily path (gallery spawns connector):

   ```powershell
   cargo build -p gallery-ui -p gallery-connector
   .\target\debug\gallery.exe
   ```

5. Unlock → **Sources** → **Connect Tato**. Library should switch immediately and
   show tiles as pages land (toast `Updating… N photos/videos…`), not only after the
   full catalogue. Final toast: `Synced N photos/videos across M channels`.
6. Library: confirm photos/videos from multiple chats appear (including a **new test
   channel** after you send clips there). If something is missing, click Library
   **Update**, or open another destination and return to Library (auto re-sync).
7. Open a video → brief spinner → first frame / autoplay (**no** “Preparing video…”
   label). Open a JPEG still. Pause → Play should resume quickly.
8. Send two new videos to a Tato test channel → Library **Update** → both tiles appear.

   Or manual two-process live:

   ```powershell
   # Terminal 1
   cargo run -p gallery-connector -- --serve
   # Terminal 2
   cargo run -p gallery-ui
   ```

If `--serve` fails with missing AuthKey or `SESSION_REVOKED`, try another key
candidate (`extract-authkey.py --save --index N`) or set `TATOTALK_HOME`.

## Progressive catalogue sync

Connect / Library **Update** pages every Tato dialog (limit 50) and commits each
page to SQLCipher immediately. The UI refreshes on a ~250 ms debounce while
`Updating… N photos/videos…` toasts, so large accounts show tiles before the
final `Synced …` summary — Android Lite `SyncService` / `SYNC_CHANGED` parity.

## Windows smoke (video decode + DESIGN.md UI + lock/strict)

Goal: H.264/AAC and HEVC playback from progressive 128 KiB chunks, with the Gallery Lite viewer behavior
tokens (rail / Library / full viewer), lock/strict still work, no plaintext temps.

**Build note:** first `cargo build` compiles OpenH264 (needs **nasm** + MSVC C++). SQLCipher
deps unchanged.

```powershell
cd C:\Users\jmarte\Desktop\media-gallery-android\desktop
cargo build -p gallery-ui -p gallery-connector

# Daily (AuthKey present): just gallery
.\target\debug\gallery.exe

# Or mock CI path (two terminals):
# cargo run -p gallery-connector -- --mock
# cargo run -p gallery-ui
```

1. Create vault with a PIN (optionally enable strict passphrase ≥20 chars on create).
2. Wide window: **rail** shows Library / Saved / Downloads / Sources (selected = `#303A29`); titles 24 sp.
3. **Settings** → lock on minimize / idle → **Save lock options** (optional strict enable).
4. **Sources** → **Connect Tato** (auto secret; spawns connector if needed; UI stays interactive while sync runs). Toast should report channel + media counts after sync.
5. Library: mock shows **demo.jpg**, **demo.png**, and **demo-stream.mp4**; thumbnails load asynchronously. Search for `demo`, select **Filters → Videos only → Done**, then clear the filter to see images again. On live AuthKey: new photos/videos from **any** Tato dialog (including a fresh test channel) must appear after Connect / Library **Update** (or after leaving Library and returning).
6. Open **demo.jpg** or **demo.png** → viewer shows the decoded still (not a “Vault locked.” overlay). Header still shows the filename / Tato · JPEG · size; **Save offline** remains available.
7. Open **demo-stream.mp4** → it **autoplays** (Android Lite parity). Expect a **brief center spinner** only until the first frame — **no** “Preparing video…” stall label (Android ViewerActivity style). Vault has only the chunks touched so far (`*.gcm`). Confirm **motion without pressing Play**. Pause / scrub / **Restart** still work; pressing **Play** after Pause must resume without a long second prepare. **Back** or **Esc** cancels decode and restores the grid.
8. **Leave-video smoke (session reclaim):** Open **demo-stream.mp4** (autoplays), press **Back**, then open **demo.jpg** (or another mp4). The still/video must open without “Vault locked.” and without needing **Lock** → PIN again. (Regression: leaving a playing video used to drop the in-RAM vault key.)
9. **Save offline** in the viewer → Downloads shows the queue, progress and controls.
10. Confirm `chunks\` under the vault contains only `*.gcm` / `*.part` (no plaintext `.mp4`).
11. Minimize or click **Lock** → vault key cleared; unlock again (PIN or strict passphrase). True lock is the only time the viewer should say the vault is locked.
12. (Admin, optional) `.\scripts\isolate-gallery-windows.ps1 -GalleryExe path\to\gallery.exe`.

## Windows downloads smoke (AuthKey **or** mock)

Same daily or two-terminal setup as above (keep a mock connector running if using `--mock`).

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
cargo build -p gallery-ui -p gallery-connector
./target/debug/gallery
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
Networking belongs only in `gallery-connector` (and future plugins inside it).
