#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --locked --features desktop --release --target-dir target/desktop
app="target/Rooster.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp macos/Info.plist "$contents/"
cp target/desktop/release/rooster "$contents/MacOS/"
sh macos/icon.sh "$contents"
codesign --force --sign "${ROOSTER_SIGN_IDENTITY:--}" "$app"
codesign --verify --strict "$app"
echo "$app"
