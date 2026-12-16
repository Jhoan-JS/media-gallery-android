# Native PC Gallery Lite (`desktop/`)

Windows + Linux Rust workspace for the native Gallery Lite port. Visual and
navigation contracts come from the Android [`DESIGN.md`](../DESIGN.md)—this is
not a redesign. The gallery process stays offline; connectors are separate
binaries.

| Crate | Binary | Role |
| --- | --- | --- |
| `gallery-core` | (lib) | Destinations, DESIGN.md color tokens, shared constants |
| `gallery-ui` | `gallery` | egui/eframe empty shell (Library / Saved / Downloads / Sources) |
| `gallery-ipc` | (lib) | Framed IPC message stubs (UDS / named pipes later) |
| `connector-tato` | `connector-tato` | Stub process; tatotalk-cli embed comes later |

## Build

Requires Rust 1.85+ (stable). On Linux, install the usual egui/winit system
packages for your distro (X11/Wayland + `libxcb`).

```sh
cd desktop
cargo test --workspace
cargo build -p gallery-ui -p connector-tato
```

Release:

```sh
cargo build --release -p gallery-ui -p connector-tato
```

## Run (Windows)

```powershell
cd desktop
cargo run -p gallery-ui
# optional stub:
cargo run -p connector-tato
```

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
