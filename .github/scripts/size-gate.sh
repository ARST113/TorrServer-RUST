#!/usr/bin/env bash
# Fail when a release artefact grew more than SIZE_GATE_PERCENT (default 15)
# percent over its committed baseline.
#
#   size-gate.sh [--require] NAME FILE [BASELINE]  check FILE against NAME's entry
#   size-gate.sh --record NAME FILE [BASELINE]     write FILE's size as NAME's entry
#
# BASELINE (default .github/size-baseline) holds "NAME BYTES" lines; # starts a
# comment. A NAME without an entry passes with a warning that prints the line
# to add, so a new target is measured on its first CI run, not guessed; with
# --require (the gate a pull request must pass) it fails instead. A file
# that shrank past the threshold passes with a notice to lower the baseline, so
# the gate keeps the savings. On GitHub Actions the result also goes to the
# step summary.
set -euo pipefail

record=0
require=0
case ${1:-} in
  --record) record=1; shift ;;
  --require) require=1; shift ;;
esac
usage="usage: size-gate.sh [--record|--require] NAME FILE [BASELINE]"
name=${1:?$usage}
file=${2:?$usage}
baseline=${3:-"$(cd "$(dirname "$0")/.." && pwd)/size-baseline"}
percent=${SIZE_GATE_PERCENT:-15}
if [[ ! "$percent" =~ ^[0-9]+$ ]]; then
  echo "SIZE_GATE_PERCENT must be a whole number, not $percent" >&2
  exit 2
fi
size=$(wc -c < "$file" | tr -d ' ')

if (( record )); then
  touch "$baseline"
  updated=$(awk -v name="$name" -v size="$size" '
    $1 == name && !done { print name " " size; done = 1; next }
    { print }
    END { if (!done) print name " " size }
  ' "$baseline")
  printf '%s\n' "$updated" > "$baseline"
  echo "$name: recorded $size bytes in $baseline"
  exit 0
fi

summary() {
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    if ! grep -q '^| Artefact | Bytes |' "$GITHUB_STEP_SUMMARY" 2>/dev/null; then
      printf '| Artefact | Bytes | Baseline | Change |\n| --- | ---: | ---: | ---: |\n' >> "$GITHUB_STEP_SUMMARY"
    fi
    printf '%s\n' "$1" >> "$GITHUB_STEP_SUMMARY"
  fi
}

base=$(awk -v name="$name" '$1 == name { print $2; exit }' "$baseline" 2>/dev/null || true)
if [[ -z "$base" ]]; then
  if (( require )); then
    echo "::error::$name: no size baseline; measured $size bytes. Add \"$name $size\" to $baseline: this gate needs one."
    summary "| $name | $size | (none) | **no baseline** |"
    exit 1
  fi
  echo "::warning::$name: no size baseline; measured $size bytes. Add \"$name $size\" to $baseline to gate it."
  summary "| $name | $size | (none) | not gated |"
  exit 0
fi
if [[ ! "$base" =~ ^[1-9][0-9]*$ ]]; then
  echo "$name: baseline \"$base\" in $baseline is not a byte count" >&2
  exit 2
fi
change=$(awk -v s="$size" -v b="$base" 'BEGIN { printf "%+.2f%%", (s - b) * 100 / b }')
if (( size * 100 > base * (100 + percent) )); then
  echo "::error::$name grew to $size bytes, $change over its $base-byte baseline (limit +$percent%). Shrink it, or raise the baseline in $baseline in the same change and say why."
  summary "| $name | $size | $base | **$change, over the +$percent% limit** |"
  exit 1
fi
if (( size * 100 < base * (100 - percent) )); then
  echo "::notice::$name shrank to $size bytes ($change); lower its baseline in $baseline to keep the savings."
else
  echo "$name: $size bytes ($change against $base)"
fi
summary "| $name | $size | $base | $change |"
