#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP_NAME="rustyMTP.app"
OUT_DIR="$ROOT_DIR/target/release/bundle/$APP_NAME"

VERSION="$(awk '
  /^\[workspace\.package\]/ { in_pkg=1; next }
  /^\[/ { in_pkg=0 }
  in_pkg && /^version[[:space:]]*=/ {
    gsub(/.*=[[:space:]]*"|"[[:space:]]*$/, "")
    print
    exit
  }
' "$ROOT_DIR/Cargo.toml")"

if [ -z "$VERSION" ]; then
    echo "error: could not read workspace version from Cargo.toml" >&2
    exit 1
fi

cd "$ROOT_DIR"
cargo build --release -p rusty-mtp-app

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/Contents/MacOS" "$OUT_DIR/Contents/Resources"

cp "$ROOT_DIR/target/release/rustymtp" "$OUT_DIR/Contents/MacOS/rustymtp"
cp "$ROOT_DIR/packaging/macos/Info.plist" "$OUT_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$OUT_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$OUT_DIR/Contents/Info.plist"

if [ -f "$ROOT_DIR/packaging/macos/AppIcon.icns" ]; then
    cp "$ROOT_DIR/packaging/macos/AppIcon.icns" "$OUT_DIR/Contents/Resources/AppIcon.icns"
fi
touch "$OUT_DIR"

echo "Built macOS app bundle ($VERSION) at: $OUT_DIR"
