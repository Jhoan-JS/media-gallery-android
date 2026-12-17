# AGENTS.md — Native PC Gallery Lite (`desktop/`)

> Agent handoff for the desktop gallery, living next to the code. A Library mirror may exist in the Project store; use this file — do not require opening the store.

**Audience.** Codex / Astra / Cursor agents picking up **video playback**, visual polish, or later connectors. Read this before changing UI or architecture.

**Owner preference (Azbryn Marte, 2026-12-17).** DESIGN.md shell polish already landed. **Current priority is real video decode / playback** — open latency and motion on the live daily gallery (msg-154 HEVC still reported broken). Daily UX (`gallery` spawns `gallery-connector`) is in place. **Telegram stays deferred** (TED-17). Gallery never gains network crates.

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

**Known residual (playback).** Code for OS HEVC + startup-window open is on `main` (#25, #26), but **Azbryn still sees msg-154 as a black spinner / not playing in daily use**. Treat that as open until verified live — do not close from unit tests alone. See **Playback / reproducción** below.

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

## Playback / reproducción (Codex owns this)

**Goal.** Opening a video in Gallery Lite on Windows should feel like Android Lite: spinner briefly (if at all), then **picture + motion**, including long HEVC clips such as **msg-154** (`hvc1`, ~34 MiB). DESIGN.md chrome is already good enough — **do not prioritize more visual polish**; fix real decode/open latency and continuous playback.

### Decode paths (do not regress)

| Codec | Path | Notes |
| --- | --- | --- |
| **H.264** | OpenH264 (`gallery-core` video demux + decode) | Progressive `read_at` from vault/IPC; working baseline |
| **HEVC** (`hvc1` / `hev1` / …) | **Windows:** Media Foundation (`video/mf.rs`), `MFSTARTUP_NOSOCKET` · **Linux:** GStreamer `appsrc` (`video/gst.rs`) | In-RAM plaintext only; **no temp files**; missing OS codec → name HEVC + MF/GStreamer, not “unsupported media type” |

Shared rules: **128 KiB** AES-GCM chunks (`max_range` / `rpc_block`); MediaCache + **prefetch / connector redial** fill ahead of the playhead; gallery crates stay **offline** (`check-gallery-no-network.sh`); network only in `gallery-connector` over IPC.

### What PRs #19–#26 already did

| PR | Fix |
| --- | --- |
| **#19** | Vault session leak when leaving the video viewer |
| **#20** | Autoplay on open; skip double-prepare |
| **#21** | Android-like open spinner; fuller Tato catalogue sync |
| **#22** | Prefetch video chunks; MP4 stills; Update after leave |
| **#23** | Still quality (~384 px); refill missing chunk over IPC |
| **#24** | Name HEVC when OpenH264 cannot decode it |
| **#25** | **OS HEVC decode** (MF / GStreamer) — end of “unsupported media type” for msg-154 |
| **#26** | **Startup window** — open decrypts **32 × 128 KiB** (Android initial lookahead), not the whole catalog object; first MF sample bounded; refill + rebuild source when the prefix ends (same shape on GStreamer) |

**Why #26 mattered.** After #25, msg-154 no longer failed the codec check, but `mf::read_plaintext` / `gst::read_all` still waited on the **entire** object (~274 chunks) before the first picture → ~40s black spinner / duration 0:00. Startup window + refill is the intended fix vs full-file decrypt.

**Lab note (not a daily-use proof).** Offline vault timing example on the agent PC once showed msg-154 open→demux ~291 ms with a cached prefix; that does **not** override Azbryn’s report that daily Gallery Lite still stalls. Codex must reproduce on the **live** gallery + connector path.

### Known residual — verify live

- **msg-154:** Azbryn still reports **black spinner / no play** in daily use after #25–#26. Assume broken until you open it yourself in `gallery` (PIN unlock → Connect Tato → open that clip) and see motion like Android.
- Compare with a known-good **H.264** clip (e.g. msg-153) on the same machine.
- Prefer wall-clock open→first frame→continuous motion over green unit tests alone. Example helper on tree: `cargo run -p gallery-core --example hevc_open_timing --release` (needs vault PIN via env; do not print secrets).

### Codex assignment

**Do**

- Own `desktop/gallery-core/src/video/` (and only the gallery-ui open/play wiring needed for latency/motion)
- Keep progressive 128 KiB + prefetch/redial; keep startup-window open (do not reintroduce full-object decrypt on open)
- Keep gallery offline; connector separate; no plaintext temps
- Prove the fix on **live** Windows Gallery Lite with msg-154 (and an H.264 control)
- Open a focused playback PR when behavior actually improves

**Don’t**

- Treat DESIGN.md / shell polish as the task
- Add Telegram / new connectors
- “Fix” by documenting that #26 should work without live verification
- Link network into gallery crates

**Done when.** Azbryn opens msg-154 in daily gallery and it plays (picture + motion) with open latency in the same ballpark as Android Lite — not a permanent black spinner.

Live-test notes from #26 (Project Library, if mounted): `internal/hevc-open-stall.md`. Related: `internal/os-hevc-playback.md`.

---

## Build / verify

```sh
cd desktop
cargo test --workspace
cargo build -p gallery-ui -p gallery-connector
./scripts/check-gallery-no-network.sh   # must pass
```

Video path needs **nasm** + C++ (OpenH264). HEVC on Windows uses Media Foundation; Linux needs GStreamer (+ libav in CI). SQLCipher needs C/CMake/Perl.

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
