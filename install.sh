#!/usr/bin/env bash
# TorrServer-RUST installer for Debian / Ubuntu with systemd.
# Installs only this fork; no upstream Seedpipe or Go TorrServer replacement.
set -Eeuo pipefail

REPO=https://github.com/ARST113/TorrServer-RUST.git
SERVICE=torrserver-rust.service
ACCOUNT=torrserver-rust
BIN=/usr/local/bin/torrserver-rust
CONFIG_DIR=/etc/torrserver-rust
CONFIG=$CONFIG_DIR/server.env
STATE=/var/lib/torrserver-rust
UNIT=/etc/systemd/system/$SERVICE
PORT=7373
PORT_SET=0
BRANCH=main
JOBS=1
DRY_RUN=0

usage() {
  cat <<'HELP'
TorrServer-RUST: install or update a dedicated service on Debian / Ubuntu.
Usage: sudo bash install.sh [--port PORT] [--branch BRANCH] [--jobs N] [--dry-run]
  --port PORT      Local HTTP port (default 7373; first installation only).
  --branch BRANCH  Branch or tag to build (default main).
  --jobs N         Parallel Cargo jobs (default 1, for small VPSes).
  --dry-run        Print the plan without installing or modifying anything.
  --help           Show this help.
Requires systemd, internet access and enough disk/RAM to compile Rust.
Local HTTP only by default; configure trusted HTTPS separately for remote clients.
Existing credentials and library are preserved on repeat installations.
HELP
}
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
log() { printf '%s\n' "$*"; }
positive_number() {
  [[ $1 =~ ^[0-9]{1,5}$ ]] || fail "Invalid $2: $1"
  local n=$((10#$1))
  (( n >= 1 && n <= $3 )) || fail "Invalid $2: $1"
}
while (($#)); do
  case $1 in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --port) (($# >= 2)) || fail 'Missing port'; positive_number "$2" port 65535; PORT=$((10#$2)); PORT_SET=1; shift 2 ;;
    --branch) (($# >= 2)) || fail 'Missing branch'; [[ $2 =~ ^[A-Za-z0-9][A-Za-z0-9._/-]*$ && $2 != *..* ]] || fail 'Invalid branch or tag'; BRANCH=$2; shift 2 ;;
    --jobs) (($# >= 2)) || fail 'Missing jobs'; positive_number "$2" jobs 128; JOBS=$((10#$2)); shift 2 ;;
    *) fail "Unknown argument: $1" ;;
  esac
done
if ((DRY_RUN)); then
  printf 'Repository: %s (branch/tag %s)\nService: %s\nListen: 127.0.0.1:%s\nBinary: %s\nConfig: %s\nState: %s\nCargo jobs: %s\n' "$REPO" "$BRANCH" "$SERVICE" "$PORT" "$BIN" "$CONFIG" "$STATE" "$JOBS"
  exit 0
fi
[[ $EUID -eq 0 ]] || fail 'Run as root, or with sudo (see --help).'
[[ -r /etc/os-release ]] || fail 'Cannot identify Linux distribution.'
# shellcheck source=/dev/null
. /etc/os-release
[[ ${ID:-} == debian || ${ID:-} == ubuntu ]] || fail 'Supported distributions: Debian and Ubuntu.'
[[ -d /run/systemd/system ]] && command -v systemctl >/dev/null || fail 'A running systemd instance is required.'
exec 9>/run/lock/torrserver-rust-install.lock
flock -n 9 || fail 'Another installer is already running.'

read_env() { sed -n "s/^$1=//p" "$CONFIG" | tail -n 1; }
if [[ -e $CONFIG ]]; then
  [[ -f $CONFIG && ! -L $CONFIG && $(stat -c '%u:%a' "$CONFIG") == 0:600 ]] || fail "Existing $CONFIG must be a root-owned 0600 regular file."
  saved_listen=$(read_env SEEDPIPE_LISTEN)
  [[ $saved_listen =~ ^127\.0\.0\.1:([0-9]{1,5})$ ]] || fail "Existing config has a non-default listener; update it manually rather than replacing it."
  saved_port=${BASH_REMATCH[1]}
  positive_number "$saved_port" port 65535
  if ((PORT_SET)) && [[ $PORT != "$saved_port" ]]; then fail 'Port is already configured; edit server.env explicitly to change it.'; fi
  PORT=$saved_port
fi
if [[ -e $UNIT ]]; then
  [[ -f $UNIT && ! -L $UNIT ]] && grep -Fxq '# Managed by TorrServer-RUST install.sh' "$UNIT" || fail "Refusing to overwrite an unrelated service: $UNIT"
fi
if [[ -e $BIN && ( ! -f $BIN || -L $BIN || ! -e $UNIT ) ]]; then fail "Refusing to replace unrecognized binary: $BIN"; fi

log 'Installing build prerequisites (no distribution upgrade)...'
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends build-essential ca-certificates curl git openssl pkg-config iproute2
if ! systemctl is-active --quiet "$SERVICE" && [[ -n $(ss -H -ltn "sport = :$PORT") ]]; then
  fail "Port $PORT is occupied. Choose another --port on a new install."
fi

if getent passwd "$ACCOUNT" >/dev/null; then
  [[ $(getent passwd "$ACCOUNT" | cut -d: -f6) == "$STATE" ]] || fail "An unrelated account named $ACCOUNT already exists."
else
  useradd --system --user-group --home-dir "$STATE" --no-create-home --shell /usr/sbin/nologin "$ACCOUNT"
fi
install -d -o "$ACCOUNT" -g "$ACCOUNT" -m 0750 "$STATE"
install -d -o root -g root -m 0700 "$CONFIG_DIR"

# Build as a non-root account in a separate temporary directory, not as root.
WORK_ROOT=$(mktemp -d /var/tmp/torrserver-rust-build.XXXXXXXX)
trap 'rm -rf -- "$WORK_ROOT"' EXIT
chmod 0711 "$WORK_ROOT"
WORK=$WORK_ROOT/build
install -d -o "$ACCOUNT" -g "$ACCOUNT" -m 0700 "$WORK"
build_as_user() (
  cd "$WORK"
  runuser -u "$ACCOUNT" -- env HOME="$WORK" CARGO_HOME="$WORK/cargo" RUSTUP_HOME="$WORK/rustup" CARGO_TARGET_DIR="$WORK/src/target" "$@"
)
log "Fetching $REPO ($BRANCH) and building from source; this can take a while..."
build_as_user git clone --depth 1 --branch "$BRANCH" -- "$REPO" "$WORK/src"
build_as_user curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 https://sh.rustup.rs -o "$WORK/rustup-init.sh"
build_as_user sh "$WORK/rustup-init.sh" -y --profile minimal --default-toolchain stable --no-modify-path
build_as_user "$WORK/cargo/bin/cargo" build --locked --release -p seedpipe --manifest-path "$WORK/src/Cargo.toml" --jobs "$JOBS"
NEW_BIN="$WORK/src/target/release/seedpipe"
[[ -x $NEW_BIN ]] || fail 'Compilation did not produce the seedpipe binary.'
build_as_user "$NEW_BIN" --version
log "Built commit: $(build_as_user git -C "$WORK/src" rev-parse HEAD)"

# Do not rotate credentials on upgrades. Only generate them on the first install.
if [[ ! -e $CONFIG ]]; then
  umask 077
  cfg_tmp=$(mktemp "$CONFIG_DIR/server.env.XXXXXX")
  printf 'SEEDPIPE_LISTEN=127.0.0.1:%s\nSEEDPIPE_TOKEN=%s\nSEEDPIPE_TORRSERVER_USER=torrserver\nSEEDPIPE_TORRSERVER_PASSWORD=%s\n' "$PORT" "$(openssl rand -hex 32)" "$(openssl rand -hex 24)" > "$cfg_tmp"
  chmod 0600 "$cfg_tmp"
  mv -T -- "$cfg_tmp" "$CONFIG"
fi
user=$(read_env SEEDPIPE_TORRSERVER_USER)
password=$(read_env SEEDPIPE_TORRSERVER_PASSWORD)
[[ -n $user && -n $password ]] || fail "Missing compatibility login or password in $CONFIG."

if [[ ! -e $UNIT ]]; then
  tmpunit=$(mktemp /etc/systemd/system/.torrserver-rust.XXXXXX)
  cat > "$tmpunit" <<'UNITFILE'
# Managed by TorrServer-RUST install.sh
[Unit]
Description=TorrServer-RUST (Seedpipe native TorrServer-compatible server)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=torrserver-rust
Group=torrserver-rust
StateDirectory=torrserver-rust
StateDirectoryMode=0750
WorkingDirectory=/var/lib/torrserver-rust
EnvironmentFile=/etc/torrserver-rust/server.env
ExecStart=/usr/local/bin/torrserver-rust serve --web-ui --state-dir /var/lib/torrserver-rust --no-upnp --no-natpmp --no-lsd --no-update-check
Restart=on-failure
RestartSec=3
UMask=0077
LimitNOFILE=65536
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes

[Install]
WantedBy=multi-user.target
UNITFILE
  chmod 0644 "$tmpunit"
  mv -T -- "$tmpunit" "$UNIT"
fi

# Replace atomically and retain the prior binary for rollback on a startup failure.
if [[ -e $BIN ]]; then cp -- "$BIN" "$WORK_ROOT/previous"; chmod 0600 "$WORK_ROOT/previous"; fi
stage=$(mktemp /usr/local/bin/.torrserver-rust.XXXXXX)
build_as_user cat "$NEW_BIN" > "$stage"
chmod 0755 "$stage"
mv -Tf -- "$stage" "$BIN"
systemctl daemon-reload

healthy() {
  local url="http://127.0.0.1:$PORT" header status
  # Credentials are passed through stdin, not the curl command line or logs.
  header=$(printf '%s:%s' "$user" "$password" | base64 -w0)
  for ((i=0;i<30;i++)); do
    if systemctl is-active --quiet "$SERVICE" && curl -fsS --max-time 2 "$url/healthz" >/dev/null 2>&1; then
      status=$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' "$url/torrserver/echo" || true)
      if [[ $status == 401 ]] && printf 'header = "Authorization: Basic %s"\n' "$header" | curl --config - -fsS --max-time 2 "$url/torrserver/echo" >/dev/null 2>&1; then return 0; fi
    fi
    sleep 1
  done
  return 1
}
if ! systemctl restart "$SERVICE" || ! healthy; then
  systemctl stop "$SERVICE" || true
  if [[ -f $WORK_ROOT/previous ]]; then
    install -m 0755 "$WORK_ROOT/previous" "$stage"
    mv -Tf -- "$stage" "$BIN"
    systemctl restart "$SERVICE" || true
    log 'Previous binary restored; check service status.'
  fi
  fail "Startup or Basic API check failed. Inspect: journalctl -u $SERVICE -n 60 --no-pager"
fi
systemctl enable "$SERVICE"
log 'Installation verified: service is running, unauthenticated API returns 401, Basic login works.'
printf '\nLocal TorrServer URL: http://127.0.0.1:%s/torrserver\nWeb UI: http://127.0.0.1:%s/ui\nLogin: %s\nPassword: %s\nPrivate configuration and web UI token: sudo cat %s\nStatus: systemctl status %s\n' "$PORT" "$PORT" "$user" "$password" "$CONFIG" "$SERVICE"
log 'For remote devices use a trusted HTTPS listener; this installer does not open ports or change firewall/proxy settings.'
