#!/usr/bin/env bash
# Fail if gallery crates pull known network / MTProto dependencies.
# Connectors are checked separately and may gain networking later.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Crate names / packages that must not appear under gallery-* dependency trees.
FORBIDDEN_REGEX='(reqwest|hyper|h2|h3|tokio-tungstenite|tungstenite|ureq|curl|surf|awc|isahc|grpc|tonic|quinn|trust-dns|hickory-dns|mtproto|grammers|telegram|tatotalk)'

PACKAGES=(gallery-core gallery-ui gallery-ipc)

echo "Checking gallery crates for forbidden network/MTProto deps…"

failed=0
for pkg in "${PACKAGES[@]}"; do
  tree="$(cargo tree -p "$pkg" --prefix none --edges normal,build)"
  # Match package names at line start (cargo tree --prefix none).
  if echo "$tree" | grep -Eiw "^${FORBIDDEN_REGEX}" >/dev/null; then
    echo "FAIL: $pkg dependency tree includes a forbidden network/MTProto crate:"
    echo "$tree" | grep -Eiw "^${FORBIDDEN_REGEX}" || true
    failed=1
  else
    echo "OK: $pkg"
  fi
done

# Refuse direct Cargo.toml dependency keys that look networked (not descriptions).
for crate_dir in gallery-core gallery-ui gallery-ipc; do
  deps="$(awk '
    BEGIN { in_deps=0 }
    /^\[/ {
      in_deps = ($0 ~ /^\[dependencies/ || $0 ~ /^\[build-dependencies/ || $0 ~ /^\[dev-dependencies/)
      next
    }
    in_deps { print }
  ' "$crate_dir/Cargo.toml")"
  if echo "$deps" | grep -Eiw "$FORBIDDEN_REGEX" >/dev/null; then
    echo "FAIL: $crate_dir/Cargo.toml lists a forbidden dependency name"
    echo "$deps" | grep -Eiw "$FORBIDDEN_REGEX" || true
    failed=1
  fi
done

if [[ "$failed" -ne 0 ]]; then
  echo "Gallery crates must stay offline. Put networking only in connector-* binaries."
  exit 1
fi

echo "All gallery packages are clear of the forbidden network/MTProto list."
