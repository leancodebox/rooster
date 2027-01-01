#!/bin/sh
set -eu
contents=$1
mkdir -p "$contents/Resources"
cp web/public/rooster.svg "$contents/Resources/Tray.svg"
work=$(mktemp -d target/icons.XXXXXX)
trap 'rm -rf "$work"' EXIT
icons="$work/Rooster.iconset"
mkdir -p "$icons"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" web/public/rooster.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size*2))
    sips -z "$double" "$double" web/public/rooster.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$contents/Resources/Rooster.icns"
test -s "$contents/Resources/Rooster.icns"
