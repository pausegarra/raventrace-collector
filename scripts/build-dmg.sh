#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Darwin ]] || { echo "macOS build host required" >&2; exit 1; }
arch="$(uname -m)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
source_dir="$work/image"
app="$source_dir/RavenTrace Installer.app"
contents="$app/Contents"
mkdir -p "$contents"/{Helpers,MacOS,Resources} "$work/Installer.iconset" target/dist
cargo build --locked --release --target-dir target
binary=target/release/raventrace-collector
version="$("$binary" --version | awk '{print $2}')"
image="$PWD/target/dist/RavenTrace-Collector-$version-macOS-$arch.dmg"
install -m 755 "$binary" "$contents/Helpers/raventrace-collector"
sed "s/VERSION/$version/g" packaging/macos/Info.plist > "$contents/Info.plist"
plutil -lint "$contents/Info.plist"
swiftc -O -target "${arch}-apple-macosx11.0" packaging/macos/Installer.swift -o "$contents/MacOS/Installer"
swift packaging/macos/Icon.swift "$work/Installer.iconset"
iconutil -c icns "$work/Installer.iconset" -o "$contents/Resources/Installer.icns"
sign=(-s "${CODESIGN_IDENTITY:--}" --force --options runtime)
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then sign+=(--timestamp); fi
codesign "${sign[@]}" "$contents/Helpers/raventrace-collector"
codesign "${sign[@]}" "$app"
codesign --verify --deep --strict "$app"
hdiutil create -quiet -volname "RavenTrace Collector" -format UDZO -fs HFS+ -srcfolder "$source_dir" "$work/release.dmg"
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then codesign "${sign[@]}" "$work/release.dmg"; fi
hdiutil verify "$work/release.dmg"
mv "$work/release.dmg" "$image"
shasum -a 256 "$image"
# Publish the exact signed helper used by the installer for CLI upgrades.
if [[ "$arch" == arm64 ]]; then
    install -m 755 "$contents/Helpers/raventrace-collector" target/dist/raventrace-collector-macos-arm64
    codesign --verify --strict target/dist/raventrace-collector-macos-arm64
fi
