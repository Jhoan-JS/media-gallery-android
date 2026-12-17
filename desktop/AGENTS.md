# AGENTS.md — Native PC Gallery Lite (`desktop/`)

> Agent handoff for the desktop gallery, living next to the code. A Library mirror may exist in the Project store; use this file — do not require opening the store.

**Audience.** Codex / Astra / Cursor agents picking up visual polish or later connectors. Read this before changing UI or architecture.

**Owner preference (Azbryn Marte, 2026-12-17).** Plan continues. Next code priority is **visual polish** (Codex/Astra). **Telegram / more connectors stay deferred** until visual work is accepted. After that: same IPC contract, per-source DB/vault isolation; optional phone favorites sync stays deferred.

---

## What this is

Native **Windows + Linux** Gallery Lite inside `media-gallery-android/desktop/` (not a separate repo). Functional parity with Android Gallery Lite — **not** Gallery Full (no ONNX / visual search / AI). Visual language is a **port of** repo-root [`DESIGN.md`](../DESIGN.md) and `app/src/main/res/values/colors.xml`, not a redesign.

| Hard rule | Detail |
| --- | --- |
| Gallery offline | `gallery` / `gallery-core` / `gallery-ui` never dial out; no MTProto/HTTP in gallery crates |
| Connectors separate | Network only in `connector-*` processes over IPC |
| Crypto | SQLCipher catalog + AES-256-GCM 128 KiB chunks; decrypt in RAM; **no plaintext temp files** |
| Toolkit | egui + eframe |
| Packaging | Portable zip first; MSIX/firewall later |

---

## Layout (crates)

```
desktop/
  gallery-core/     # vault, catalog, MediaCache, video decode, theme tokens
  gallery-ui/       # egui shell → binary `gallery`
  gallery-ipc/      # framed UDS / named-pipe IPC + mutual auth
  connector-tato/   # embeds tatotalk-cli; AuthKey + MTProto only here
  packaging/        # windows-portable, network-isolation
  scripts/          # check-gallery-no-network, isolate-gallery-*
  README.md         # Windows/Linux smoke steps
  AGENTS.md         # this handoff (in-repo)
```

Windows vault default: `%LOCALAPPDATA%\GalleryLite\vault`  
Linux: `~/.local/share/gallery-lite/vault`  
Override: `GALLERY_VAULT`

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
| Video + light UI | Progressive **H.264** (OpenH264) Play/Pause/scrub/Restart; full-bleed viewer; rail selected `#303A29`; Videos filter |

**Known UX debt (why visual polish is next).** Functionally OK after video PR; Azbryn still finds the UI too rough / “muy fea”. Do **not** invent a new brand. Tighten egui to match Android DESIGN.md density, hierarchy, empty states, grid, viewer chrome, and spacing. Prefer polish over new features.

**Out of scope until asked.** Telegram connector, web/local import connectors, phone↔PC favorites sync, macOS, Gallery Full AI, cloud sync, telemetry.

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
gallery (offline)  ◄── IPC UDS/pipe + mutual auth ──►  connector-tato (network)
  SQLCipher + vault                                         embeds tatotalk-cli
  MediaCache / video decode                                 AuthKey only here
```

Logical IPC ops (Android Source parity): `identity`, `capabilities`, `channels`, `page`, `thumb`, `range` / `range_blocks`. Protocol ≥2; **`max_range` = 128 KiB** (`rpc_block`). Hex framing: larger ranges blew `MAX_FRAME_BYTES` and crashed the connector — keep one chunk per frame.

Per-source isolation (like Android): `library.db` / `library-{key}.db`, `vault` / `vault-{key}`. UI viewports are PC-local (`desktop:` keys); not phone-synced.

---

## Bugs already fixed (do not regress)

1. **IPC frame blow-up** — hex doubles size; cap ranges at 128 KiB; trim before hex; oversized → RPC error, keep session alive.
2. **UI freeze** — Connect / sync / thumbs / decode off the egui thread.
3. **Wait-for-whole-file** — progressive `read_at` into decoder; Save offline is the only full walk.
4. **Manual `GALLERY_IPC_SECRET`** — auto load-or-create `%LOCALAPPDATA%\GalleryLite\ipc.secret` (or Linux XDG path); env only for CI override.

---

## Build / verify

```sh
cd desktop
cargo test --workspace
cargo build -p gallery-ui -p connector-tato
./scripts/check-gallery-no-network.sh   # must pass
```

Video path needs **nasm** + C++ (OpenH264). SQLCipher needs C/CMake/Perl.

Windows smoke (mock, no AuthKey):

```powershell
cd desktop
$env:GALLERY_IPC_ENDPOINT = "\\.\pipe\gallery-lite-thumbs"
# Terminal 1
cargo run -p connector-tato -- --mock
# Terminal 2
cargo run -p gallery-ui
```

Expect: unlock → Connect Tato → demo.jpg/png/mp4 → Play/scrub on mp4 → vault only `*.gcm`/`*.part`. Full steps in `desktop/README.md`.

CI: desktop workflow. Note: Android **Recovery** job on main can fail (`sdkmanager` missing) — unrelated to desktop; do not “fix” unless asked.

---

## Visual polish assignment (current)

**Goal.** Make the egui shell look and feel like Android Gallery Lite per DESIGN.md — hierarchy, spacing, rail, library grid, empty states, source picker, downloads list, viewer chrome — without changing product architecture.

**Do**

- Work in `desktop/gallery-ui` (and theme tokens in `gallery-core` if needed)
- Match DESIGN.md / `colors.xml` exactly; no new palette or “AI default” look
- Improve density, alignment, typography scale, selected states, empty/error CTAs, media grid tiles, viewer controls
- Keep Play/scrub/progressive decode working
- Keep `check-gallery-no-network.sh` green; `cargo test --workspace` green
- Open a focused PR; document Windows smoke deltas in `desktop/README.md` if UX steps change

**Don’t**

- Add Telegram / web / local-import connectors
- Link network crates into gallery
- Write plaintext media temps
- Redesign IA (destination order, rail destinations, source model)
- Touch Android Gradle / Recovery CI unless required for desktop publication paths

**Done when.** Azbryn can run gallery + mock connector on Windows and the shell no longer feels like a rough scaffold; visually recognizably DESIGN.md.

---

## Later (queued — not this pass)

`more-connectors`: Telegram (then web/local import) behind the **same** IPC contract; per-source DB/vault isolation; optional favorites sync with phone **deferred**. Start only after explicit go-ahead.

Plan file (Project Library): `/cursor/stores/self/plans/native-desktop-gallery.plan.md`  
Phase notes: `/cursor/stores/self/internal/phase*.md`, `video-decode-ui-polish.md`

---

## Quick pointer paths

| Need | Path |
| --- | --- |
| Design contract | `DESIGN.md` (repo root) |
| Colors | `app/src/main/res/values/colors.xml` |
| Desktop smoke / AuthKey | `desktop/README.md` |
| No-network gate | `desktop/scripts/check-gallery-no-network.sh` |
| Isolation | `desktop/packaging/network-isolation.md` |
| Tato Android contract (logical) | `connectors/tato/README.md` |
| Privacy | `docs/privacy.md` |
