# AGENTS.md — Native PC Gallery Lite (`desktop/`)

> Agent handoff for the desktop gallery, living next to the code. A Library mirror may exist in the Project store; use this file — do not require opening the store.

**Audience.** Codex / Astra / Cursor agents picking up visual polish or later connectors. Read this before changing UI or architecture.

**Owner preference (Azbryn Marte, 2026-12-17).** After lock/strict + visual polish: **daily UX** — `gallery` alone starts `gallery-connector` with default IPC/secret. Rename `connector-tato` → `gallery-connector` is done. **Telegram stays deferred** (TED-17) until daily path is solid; plug Telegram into `gallery-connector/src/sources/` later. Gallery never gains network crates.

---

## What this is

Native **Windows + Linux** Gallery Lite inside `media-gallery-android/desktop/` (not a separate repo). Functional parity with Android Gallery Lite — **not** Gallery Full (no ONNX / visual search / AI). Visual language is a **port of** repo-root [`DESIGN.md`](../DESIGN.md) and `app/src/main/res/values/colors.xml`, not a redesign.

| Hard rule | Detail |
| --- | --- |
| Gallery offline | `gallery` / `gallery-core` / `gallery-ui` never dial out; no MTProto/HTTP in gallery crates |
| Connector separate | Network only in `gallery-connector` (may be **spawned** by gallery; never embedded/linked into gallery) |
| Crypto | SQLCipher catalog + AES-256-GCM 128 KiB chunks; decrypt in RAM; **no plaintext temp files** |
| Toolkit | egui + eframe |
| Packaging | Portable zip first; MSIX/firewall later |

---

## Layout (crates)

```
desktop/
  gallery-core/        # vault, catalog, MediaCache, video decode, theme tokens
  gallery-ui/          # egui shell → binary `gallery` (+ connector_spawn)
  gallery-ipc/         # framed UDS / named-pipe IPC + mutual auth
  gallery-connector/   # networked process; sources/tato today; telegram later
  packaging/           # windows-portable, network-isolation
  scripts/             # check-gallery-no-network, isolate-gallery-*
  README.md            # Daily use (Windows) + manual mock/CI
  AGENTS.md            # this handoff (in-repo)
```

**Rename mapping:** `connector-tato` → `gallery-connector` (crate + binary / `.exe`). Old name removed (no alias).

Windows vault default: `%LOCALAPPDATA%\GalleryLite\vault`  
Linux: `~/.local/share/gallery-lite/vault`  
Override: `GALLERY_VAULT`

Default IPC (when `GALLERY_IPC_ENDPOINT` unset): Windows `\\.\pipe\gallery-lite` · Linux `/tmp/gallery-lite.sock`

---

## What already shipped (merged on `main`)

Phases landed as PRs **#5–#15** on `media-gallery-android`. Summary:

| Phase | What landed |
| --- | --- |
| Scaffold | Rust workspace, Win+Linux CI (`.github/workflows/desktop.yml`), portable zip notes, no-network script |
| Vault | SQLCipher + AES-GCM chunks, PIN + optional strict passphrase (Argon2id), OS key wrap |
| UI shell | Rail Library / Saved / Downloads / Sources; source picker; empty states; DESIGN tokens in `theme` |
| IPC | Length-prefixed frames; UDS Linux / named pipes Windows; mutual auth; **auto `ipc.secret`** pairing |
| Tato connector | Separate process; embeds tatotalk-cli; AuthKey never in gallery |
| Thumbs / chunks | Async thumbs; 128 KiB ranges; MediaCache; progressive stream (not full-file wait) |
| Downloads | Resumable offline queue; vault-only writes |
| Lock / strict | Idle/minimize lock; strict passphrase; OS isolation docs/scripts |
| Video + light UI | Progressive **H.264** (OpenH264); **HEVC** via Windows Media Foundation or Linux GStreamer (startup window + refill, in RAM, no temp files); Play/Pause/scrub/Restart; full-bleed viewer; rail selected `#303A29`; Videos filter |
| Daily launcher | `gallery-connector` rename; gallery spawns `--serve` on Connect when needed |

**Known UX debt.** Functionally OK after video PR; visual polish (Codex/Astra) may still refine DESIGN.md density. Prefer polish over new features; do **not** invent a new brand.

**Out of scope until asked.** Telegram source plugin, web/local import, phone↔PC favorites sync, macOS, Gallery Full AI, cloud sync, telemetry.

---

## DESIGN.md contract (must follow)

From repo-root `DESIGN.md`:

- Destinations order: **Library → Saved → Downloads → Sources**
- Wide window: **rail** (Android: ≥600 dp wide / 340 dp high); phone uses bottom bar — desktop uses rail
- Library header: current source + search beside filters
- Viewer: full screen; Back restores grid position; per-view search/scroll where retention allows
- Colors: surface `#141715`, raised `#1D221E`, accent `#BDC9A4`, text `#E8ECE5`, selected destination `#303A29`
- Type: sans-serif; toolbar titles **24 sp**; directory rows **16** label / **13** supporting; **48 dp** touch targets; nav labels may wrap two lines
- Empty library → useful CTAs (import / filters / source setup)
- Source picker from library header

Primary UI code: `desktop/gallery-ui/src/` (especially `shell.rs`, theme, viewer). Tokens also live under `gallery-core`.

---

## Architecture (do not break)

```
gallery (offline)  ──may spawn──►  gallery-connector (network)
       ▲                                    │
       └──── IPC UDS/pipe + mutual auth ────┘
  SQLCipher + vault                    sources/tato (AuthKey)
  MediaCache / video decode            sources/telegram later
```

- **Daily:** run `gallery` only; **Sources → Connect Tato** reuses a listening connector or spawns `gallery-connector --serve`. Child lifetime owned by gallery; external connectors are never killed.
- **CI/mock:** start `gallery-connector --mock` yourself (two-process).
- Discover binary: next to `gallery` → `PATH` → `GALLERY_CONNECTOR`.

Logical IPC ops (Android Source parity): `identity`, `capabilities`, `channels`, `page`, `thumb`, `range` / `range_blocks`. Protocol ≥2; **`max_range` = 128 KiB** (`rpc_block`). Hex framing: larger ranges blew `MAX_FRAME_BYTES` and crashed the connector — keep one chunk per frame.

Per-source isolation (like Android): `library.db` / `library-{key}.db`, `vault` / `vault-{key}`. UI viewports are PC-local (`desktop:` keys); not phone-synced.

---

## Bugs already fixed (do not regress)

1. **IPC frame blow-up** — hex doubles size; cap ranges at 128 KiB; trim before hex; oversized → RPC error, keep session alive.
2. **UI freeze** — Connect / sync / thumbs / decode off the egui thread.
3. **Wait-for-whole-file** — progressive `read_at` into decoder; Save offline is the only full walk.
4. **Manual `GALLERY_IPC_SECRET`** — auto load-or-create `%LOCALAPPDATA%\GalleryLite\ipc.secret` (or Linux XDG path); env only for CI override.
5. **Manual two-terminal daily path** — gallery spawns connector with defaults; mock stays for CI.

---

## Build / verify

```sh
cd desktop
cargo test --workspace
cargo build -p gallery-ui -p gallery-connector
./scripts/check-gallery-no-network.sh   # must pass
```

Video path needs **nasm** + C++ (OpenH264). SQLCipher needs C/CMake/Perl.

Windows daily:

```powershell
cd C:\Users\jmarte\Desktop\media-gallery-android\desktop
cargo build -p gallery-ui -p gallery-connector
.\target\debug\gallery.exe
# Unlock → Sources → Connect Tato
```

Windows mock (CI):

```powershell
cargo run -p gallery-connector -- --mock   # terminal 1
cargo run -p gallery-ui                    # terminal 2
```

CI: desktop workflow. Note: Android **Recovery** job on main can fail (`sdkmanager` missing) — unrelated to desktop; do not “fix” unless asked.

---

## Later (queued — not this pass)

`more-connectors`: Telegram (then web/local import) inside **`gallery-connector/src/sources/`** behind the same IPC contract; per-source DB/vault isolation; optional favorites sync with phone **deferred**. Start only after explicit go-ahead.

Plan file (Project Library): `/cursor/stores/self/plans/native-desktop-gallery.plan.md`

---

## Quick pointer paths

| Need | Path |
| --- | --- |
| Design contract | `DESIGN.md` (repo root) |
| Colors | `app/src/main/res/values/colors.xml` |
| Daily use / AuthKey / mock | `desktop/README.md` |
| No-network gate | `desktop/scripts/check-gallery-no-network.sh` |
| Isolation | `desktop/packaging/network-isolation.md` |
| Tato Android contract (logical) | `connectors/tato/README.md` |
| Privacy | `docs/privacy.md` |
