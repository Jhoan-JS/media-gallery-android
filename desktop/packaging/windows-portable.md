# Windows portable zip

Ship a folder you can unzip anywhere and run. No installer, no MSIX yet.

## Prerequisites

- Windows 10 or 11 (x64)
- [Rust](https://rustup.rs/) stable ≥ 1.85 (MSVC toolchain): `rustup default stable-x86_64-pc-windows-msvc`
- Visual Studio Build Tools with the “Desktop development with C++” workload (MSVC linker + CMake for bundled SQLCipher + OpenH264)
- [NASM](https://www.nasm.us/) on `PATH` (OpenH264 assembly; Chocolatey: `choco install nasm`)

## Build release binaries

From a Developer PowerShell (or any shell where `cargo` and `link.exe` work):

```powershell
cd desktop
cargo build --release -p gallery-ui -p gallery-connector
```

Outputs:

- `target\release\gallery.exe` — UI shell (no Internet / no MTProto; may spawn connector)
- `target\release\gallery-connector.exe` — networked process (Tato today; was `connector-tato.exe`)

## Assemble the zip

```powershell
$stage = "packaging\stage\GalleryLite-win-x64"
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item target\release\gallery.exe $stage\
Copy-Item target\release\gallery-connector.exe $stage\
Copy-Item README.md $stage\
Compress-Archive -Path "$stage\*" -DestinationPath "packaging\GalleryLite-win-x64.zip" -Force
```

Unzip on a test PC and run `gallery.exe`. First launch: create a PIN to initialize the encrypted vault under `%LOCALAPPDATA%\GalleryLite\vault` (or set `GALLERY_VAULT`). Keep `gallery-connector.exe` next to `gallery.exe` so **Sources → Connect Tato** can spawn it with defaults.

## Network isolation

Gallery is designed never to dial out. For a daily-driver Windows install, block outbound traffic for `gallery.exe` (admin PowerShell):

```powershell
.\scripts\isolate-gallery-windows.ps1 -GalleryExe "$pwd\packaging\stage\GalleryLite-win-x64\gallery.exe"
```

Leave `gallery-connector.exe` unrestricted. Full Linux/Windows notes:
[network-isolation.md](network-isolation.md). CI also runs
`scripts/check-gallery-no-network.sh` so gallery crates cannot quietly depend on
HTTP/MTProto libraries.

## IPC secret (auto)

First run of gallery or `gallery-connector` creates
`%LOCALAPPDATA%\GalleryLite\ipc.secret` (owner file). Both processes load it —
no manual `$env:GALLERY_IPC_SECRET` for normal use. Override with that env var
or `GALLERY_IPC_SECRET_FILE` for CI. Default pipe: `\\.\pipe\gallery-lite`.
