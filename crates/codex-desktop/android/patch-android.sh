#!/usr/bin/env bash
# Run after `cargo tauri android init` (from crates/codex-desktop). Lets the WebView reach
# the embedded server at http://127.0.0.1:<port>, which release builds otherwise block
# as cleartext traffic, while keeping HTTPS required for every other host.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
app="$here/../gen/android/app/src/main"
manifest="$app/AndroidManifest.xml"
[ -f "$manifest" ] || { echo "error: $manifest not found; run 'cargo tauri android init' first" >&2; exit 1; }
mkdir -p "$app/res/xml"
cp "$here/network_security_config.xml" "$app/res/xml/network_security_config.xml"
if ! grep -q 'android:networkSecurityConfig' "$manifest"; then
  sed -i.bak 's#<application#<application android:networkSecurityConfig="@xml/network_security_config"#' "$manifest"
  rm -f "$manifest.bak"
fi
grep -q 'android:networkSecurityConfig="@xml/network_security_config"' "$manifest" || { echo "error: could not patch $manifest" >&2; exit 1; }
echo "Patched $manifest"
