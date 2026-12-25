#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <program> <version> <output-folder>" >&2
  exit 2
fi

program="$1"
version="$2"
output="$3"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "version must be N.N.N digits: $version" >&2
  exit 2
fi

if [ ! -f "$program" ]; then
  echo "program not found: $program" >&2
  exit 1
fi
if [ "$(lipo -archs "$program" 2>/dev/null || true)" != "arm64" ]; then
  echo "program is not an arm64 Mach-O: $program" >&2
  exit 1
fi

mkdir -p "$output"
app="$output/EVE Means of Profit.app"
zip="$output/eve-means-of-profit-$version-macos-arm64.zip"
rm -rf "$app" "$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

cp "$program" "$app/Contents/MacOS/eve-means-of-profit"
chmod 755 "$app/Contents/MacOS/eve-means-of-profit"
cp "$script_dir/icon.icns" "$app/Contents/Resources/icon.icns"

sed "s/@VERSION@/$version/g" "$script_dir/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

codesign --force --sign - --identifier io.github.axillv.eve-means-of-profit "$app"
codesign --verify --deep --strict "$app"

ditto -c -k --norsrc --keepParent "$app" "$zip"

unpacked="$(mktemp -d)"
trap 'rm -rf "$unpacked"' EXIT
ditto -x -k "$zip" "$unpacked"
codesign --verify --deep --strict "$unpacked/EVE Means of Profit.app"
