#!/usr/bin/env bash
# Write THIRD-PARTY-LICENSES.txt: the license texts and copyright lines of
# every Rust crate linked into a release artefact (cargo-about, with
# about.toml and about.hbs), then the licenses of the web console's bundled
# assets and the TV app's icons. Every archive, the OCI image, the Homebrew
# formula and the TV APK ship it next to LICENSE and NOTICE.
#
#   third-party-licenses.sh [OUT]    default OUT: THIRD-PARTY-LICENSES.txt
#
# Needs cargo-about CARGO_ABOUT_VERSION (pinned below):
#   cargo install --locked --features cli cargo-about@0.9.3
# It fails when a crate's license is not accepted in about.toml, which is how
# CI catches a new dependency under an unlisted license.
set -euo pipefail

version=${CARGO_ABOUT_VERSION:-0.9.3}
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-$root/THIRD-PARTY-LICENSES.txt}

if ! have=$(cargo about --version 2>/dev/null); then
  echo "cargo-about is needed: cargo install --locked --features cli cargo-about@$version" >&2
  exit 2
fi
if [[ "$have" != "cargo-about $version" ]]; then
  echo "$have found, but the output is pinned to cargo-about $version:" >&2
  echo "  cargo install --locked --features cli cargo-about@$version" >&2
  exit 2
fi

tmp=$(mktemp "${TMPDIR:-/tmp}/third-party.XXXXXX")
trap 'rm -f "$tmp"' EXIT
# --fail: an unaccepted or unidentified license is an error, not a warning.
(cd "$root" && cargo about generate --locked --all-features --fail \
  -c about.toml about.hbs) > "$tmp"

assets="$root/crates/httpd/src/web_ui/assets"
section() {
  printf '\n================================================================================\n%s\n' "$1"
  printf -- '--------------------------------------------------------------------------------\n\n'
}
{
  printf '\n\nBUNDLED ASSETS\n\n'
  printf 'The web console (--web-ui, and the TV app'\''s phone console) embeds these\n'
  printf 'files in the binary.\n'
  section "HLS.js 1.7.5 (desktop hls.min.js), Apache License 2.0"
  cat "$assets/HLS-LICENSE.txt"
  section "Datastar (datastar.js), MIT License"
  cat "$assets/DATASTAR-LICENSE.md"
  section "daisyUI (compiled into app.css), MIT License"
  cat "$assets/DAISYUI-LICENSE.txt"
  section "Tailwind CSS (compiled into app.css), MIT License"
  cat "$assets/TAILWIND-LICENSE.txt"
  section "Lucide icons (inlined in the console's pages), ISC License"
  cat "$assets/LUCIDE-LICENSE.txt"
  section "Material Symbols (TV app icons), Apache License 2.0"
  cat <<'EOF'
The TV app's settings icon is Material Symbols "settings"
(https://github.com/google/material-design-icons), Copyright Google LLC,
licensed under the Apache License, Version 2.0; the full text is in the
LICENSE file that comes with seedpipe.
EOF
} >> "$tmp"

# mktemp makes it owner-only; the image's non-root user and anyone installing must read it.
chmod 0644 "$tmp"
mv "$tmp" "$out"
trap - EXIT
echo "Wrote $out ($(grep -c '^Used by:$' "$out") licenses)" >&2
