#!/usr/bin/env bash
# Run the gallery binary with an empty network namespace (no IP routing).
# Connectors must run outside this wrapper so they can dial Tato/Telegram DCs.
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 /path/to/gallery [args…]" >&2
  echo "Example: $0 ./target/release/gallery" >&2
  exit 2
fi

if ! command -v unshare >/dev/null 2>&1; then
  echo "unshare not found (util-linux). Prefer a systemd unit with PrivateNetwork=yes." >&2
  echo "See packaging/network-isolation.md" >&2
  exit 1
fi

echo "Starting gallery with unshare -n (PrivateNetwork-equivalent). Connector stays networked."
exec unshare -n -- "$@"
