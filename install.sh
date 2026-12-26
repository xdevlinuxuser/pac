#!/usr/bin/env bash
# Build and install pac into /usr/local/bin (inside sudo's default secure_path)
# so that `sudo pac install <pkg>` works out of the box.
set -euo pipefail

PREFIX="${PREFIX:-/usr/local}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

cargo build --release --manifest-path "$ROOT/Cargo.toml"
install -Dm755 "$ROOT/target/release/pac" "$PREFIX/bin/pac"

echo "Installed $PREFIX/bin/pac"
echo "Next: run 'pac setup' and then 'source ~/.bashrc' to enable aliases and completion."
