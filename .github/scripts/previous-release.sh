#!/usr/bin/env bash
# Print the newest stable tag below the target, or an empty line if none.
# A release candidate upgrades from the version before its stable release.
set -euo pipefail
tag=${1:?expected target tag}
stable=${2:?expected file of release tags}
target=${tag%%-rc.*}
# Include the target as a sentinel even if it has not been published yet.
{ cat "$stable" && printf '\n%s\n' "$target"; } |
  grep -E '^v[0-9]+[.][0-9]+[.][0-9]+$' | sort -Vu |
  awk -v target="$target" '$0 == target { print prev } { prev=$0 }'
