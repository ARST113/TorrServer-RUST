#!/usr/bin/env bash
# Write seedpipe-browser-VERSION.zip, the extension as releases attach it and
# the Chrome Web Store takes it.
#
#   pack.sh [OUT_DIR]    default OUT_DIR: integrations/browser/dist
#
# VERSION is the workspace's (Cargo.toml). Chrome takes numbers only, so a
# candidate's full version is in version_name.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
mkdir -p "${1:-$here/dist}"
out=$(cd "${1:-$here/dist}" && pwd)

node "$here/test.js"
version=$(bash "$root/.github/scripts/version.sh" | sed -n 's/^version=//p')

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Only files git knows or would add: no editor or system leftovers.
(cd "$here/extension" && git ls-files --cached --others --exclude-standard) | while IFS= read -r file; do
  mkdir -p "$work/$(dirname "$file")"
  cp "$here/extension/$file" "$work/$file"
done
cp "$root/LICENSE" "$root/NOTICE" "$work/"
node - "$work/manifest.json" "$version" <<'JS'
const { readFileSync, writeFileSync } = require('node:fs');
const [file, version] = process.argv.slice(2);
const manifest = JSON.parse(readFileSync(file, 'utf8'));
manifest.version = version.replace(/-.*/, '');
if (manifest.version !== version) manifest.version_name = version;
writeFileSync(file, `${JSON.stringify(manifest, null, 2)}\n`);
JS

zip="$out/seedpipe-browser-$version.zip"
rm -f "$zip"
(cd "$work" && zip -q -X -D -r "$zip" .)
echo "$zip"
