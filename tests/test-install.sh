#!/usr/bin/env bash
set -euo pipefail
SCRIPT=${1:-$(dirname "$0")/../install.sh}
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
# The installer must support inspection without elevated privileges or network.
[[ -f $SCRIPT ]] || fail 'installer missing'
help=$(bash "$SCRIPT" --help)
[[ $help = *--dry-run* && $help = *--port* ]] || fail 'help does not document safe preview and port'
plan=$(bash "$SCRIPT" --dry-run)
[[ $plan = *ARST113/TorrServer-RUST* && $plan = *127.0.0.1:7373* && $plan = *torrserver-rust.service* ]] || fail 'wrong default plan'
plan=$(bash "$SCRIPT" --dry-run --port 8091 --branch feat/torrserver-simple-basic)
[[ $plan = *127.0.0.1:8091* && $plan = *feat/torrserver-simple-basic* ]] || fail 'custom options absent in plan'
for bad in 0 65536 not-a-port '2+2' 080000; do
  if bash "$SCRIPT" --dry-run --port "$bad" >/dev/null 2>&1; then fail "accepted invalid port $bad"; fi
done
for bad in '--branch=main' '--unknown' '--port' '--branch'; do
  if bash "$SCRIPT" --dry-run "$bad" >/dev/null 2>&1; then fail "accepted invalid argument $bad"; fi
done
if bash "$SCRIPT" --dry-run --branch '--upload-pack=bad' >/dev/null 2>&1; then fail 'accepted unsafe ref'; fi
printf 'PASS: installer help, default/custom plan, argument validation\n'
