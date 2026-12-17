# OS-level network isolation for the gallery process

The gallery binary is designed never to dial out. `gallery-connector` (Tato
today; Telegram later inside the same process) is the only networked binary.
Prefer OS isolation as a hard backstop in addition to the Cargo
`check-gallery-no-network` CI gate.

## Linux — PrivateNetwork / network namespace

### systemd user unit (recommended)

```ini
# ~/.config/systemd/user/gallery-lite.service
[Unit]
Description=Gallery Lite (no network)
After=graphical-session.target

[Service]
Type=simple
ExecStart=%h/.local/bin/gallery
# No IP stack for this process or its children.
PrivateNetwork=yes
# Optional hardening:
# ProtectSystem=strict
# ProtectHome=read-only
# ReadWritePaths=%h/.local/share/gallery-lite

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now gallery-lite.service
```

`PrivateNetwork=yes` gives the gallery an empty network namespace (loopback
only). The connector must run as a **separate** unit **without**
`PrivateNetwork`, talking over the Unix domain socket / named pipe IPC path.

### One-shot wrapper (`unshare -n`)

```sh
# From desktop/
./scripts/isolate-gallery-linux.sh ~/.local/bin/gallery
# or:
./scripts/isolate-gallery-linux.sh ./target/release/gallery
```

The script runs `unshare -n -- …` so the gallery process has no routing table.
Start `gallery-connector` in a normal shell (with network) **before** the
isolated gallery. Children inherit the empty netns, so gallery auto-spawn would
not give the connector Internet under `unshare -n` / `PrivateNetwork=yes`.

### Optional Landlock / AppArmor

Landlock or a distro AppArmor profile can further deny `connect(2)` /
`AF_INET`. Treat those as optional hardening; `PrivateNetwork` / `unshare -n`
is the baseline for v1.

## Windows — firewall outbound block

Block outbound Internet for `gallery.exe` while leaving `gallery-connector.exe`
unrestricted (spawned children use a different image path, so they stay allowed).

### PowerShell (admin)

```powershell
# From desktop/ (adjust -Program to your install path)
.\scripts\isolate-gallery-windows.ps1 -GalleryExe "C:\Tools\GalleryLite\gallery.exe"
```

The script creates a local firewall rule:

- Name: `Gallery Lite — block gallery.exe outbound`
- Direction: Outbound
- Action: Block
- Program: full path to `gallery.exe`

Remove with:

```powershell
.\scripts\isolate-gallery-windows.ps1 -GalleryExe "C:\Tools\GalleryLite\gallery.exe" -Remove
```

### Notes

- Portable zip installs: point `-GalleryExe` at the unzipped `gallery.exe`.
- MSIX / AppContainer networking restrictions can follow later packaging.
- WFP callout drivers are out of scope for v1; Windows Filtering Platform
  firewall rules are enough for a daily-driver backstop.
- Confirm with Resource Monitor / `Get-NetTCPConnection` that `gallery.exe`
  has no remote endpoints while `gallery-connector.exe` may.

## Verify build-time offline gallery crates

```sh
cd desktop
./scripts/check-gallery-no-network.sh
```

CI runs the same check on Linux and Windows.
