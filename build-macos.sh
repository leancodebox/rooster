#!/bin/sh
set -eu
cd "$(dirname "$0")"
make package-darwin

desktop=$(osascript -e 'POSIX path of (path to desktop folder)')
desktop=${desktop%/}
test -d "$desktop"
app="$desktop/Rooster.app"
source_app=target/Rooster.app

if [ -L "$app" ] || { [ -e "$app" ] && [ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" != com.leancodebox.rooster ]; }; then
    echo "Refusing to replace an unrelated app or symlink: $app" >&2
    exit 1
fi

# Stage on the destination volume. The old bundle stays intact for rollback,
# including resources that an already running instance may still need.
stage=$(mktemp -d "$desktop/.rooster-install.XXXXXX")
staged="$stage/Rooster.app"
trap 'rm -rf "$stage"' EXIT
ditto "$source_app" "$staged"
codesign --verify --strict "$staged"
if [ -e "$app" ]; then
    if diff -qr "$staged" "$app" >/dev/null && codesign --verify --strict "$app"; then
        echo "Already up to date: $app"
        exit 0
    fi
    # macOS mv cannot atomically replace a nonempty directory.
    clang -x c -o "$stage/swap" - <<'C'
#include <stdio.h>
int main(int argc, char **argv) {
    if (argc != 3) return 2;
    if (renamex_np(argv[1], argv[2], RENAME_SWAP) == 0) return 0;
    perror("Cannot swap Rooster bundles");
    return 1;
}
C
    # From the swap onward the staging directory may hold the only rollback copy.
    trap - EXIT
    "$stage/swap" "$staged" "$app"
    rm "$stage/swap"
    echo "Previous version: $staged"
else
    mv "$staged" "$app"
fi
echo "Installed: $app"
