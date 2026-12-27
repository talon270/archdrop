#!/bin/sh
# Build androp and put it in ~/.local/bin. Run it again after each change.
# It makes no key and no menu entry: README.md, "Set it up", has those. On Arch, packaging/PKGBUILD is the better way.
set -eu
cd "$(dirname "$0")/src-tauri"
# Outside the project: the build is over 1 GB.
target="${CARGO_TARGET_DIR:-$HOME/.cache/androp-build/app}"
for tool in cargo protoc wl-paste; do
    command -v "$tool" >/dev/null || { echo "$tool is missing. See README.md, "Build it yourself"."; exit 1; }
done
cargo build --release --locked --target-dir "$target"
install -Dm755 "$target/release/androp" "$HOME/.local/bin/androp"
echo "Installed: $HOME/.local/bin/androp"
