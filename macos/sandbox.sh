#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
root="${1:-$PWD/.local-test}"
app="$root/Rooster Test.app"
if [ -e "$app" ]; then
    echo "Test app already exists. Open $app or move it aside after quitting it." >&2
    exit 1
fi
mkdir -p "$root/data"
cargo build --locked --release --features sandbox --target-dir target/sandbox
stage=$(mktemp -d "$root/build.XXXXXX")
contents="$stage/Rooster Test.app/Contents"
mkdir -p "$contents/MacOS"
cp target/sandbox/release/rooster "$contents/MacOS/"
sed -e 's/com.leancodebox.rooster</com.leancodebox.rooster.sandbox</' \
    -e 's|<string>Rooster</string>|<string>Rooster Test</string>|g' \
    macos/Info.plist > "$contents/Info.plist"
sh macos/icon.sh "$contents"
codesign --force --sign - "$stage/Rooster Test.app"
codesign --verify --strict "$stage/Rooster Test.app"
mv "$stage/Rooster Test.app" "$app"
rmdir "$stage"
echo "$app"
