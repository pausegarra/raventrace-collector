#!/bin/bash
# Optional Developer ID signing on a disposable macOS release runner.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${MACOS_SIGNING_IDENTITY:?}" "${MACOS_CERTIFICATE_P12_B64:?}" "${MACOS_CERTIFICATE_PASSWORD:?}"
: "${APPLE_ID:?}" "${APPLE_TEAM_ID:?}" "${APPLE_APP_PASSWORD:?}"
umask 077
dir=$(mktemp -d)
keychain="$dir/release.keychain-db"
password=$(openssl rand -hex 32)
trap 'security delete-keychain "$keychain" >/dev/null 2>&1 || true; unlink "$dir/cert.p12" 2>/dev/null || true' EXIT
printf '%s' "$MACOS_CERTIFICATE_P12_B64" | base64 -D > "$dir/cert.p12"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$dir/cert.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" login.keychain-db
export CODESIGN_IDENTITY="$MACOS_SIGNING_IDENTITY"
./scripts/build-dmg.sh
dmg="target/dist/RavenTrace-Collector-$GITHUB_REF_NAME-macOS-arm64.dmg"
xcrun notarytool submit "$dmg" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" --wait
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
hdiutil verify "$dmg"
