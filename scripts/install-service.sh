#!/usr/bin/env bash
# Run wallplan as a service on a Linux machine (systemd), so any device on your home network can open the map at
# http://<this machine's address>:<port>. Devices outside your network are refused.
#
#   scripts/install-service.sh /path/to/codebase [port]     map it and serve it from now on (default port 4378)
#   scripts/install-service.sh --remove /path/to/codebase
#
# Run it on the machine itself, as the user who owns the code (not root). One service per codebase; give each
# its own port. Afterwards: `systemctl --user status wallplan-<name>`, logs with `journalctl --user -u wallplan-<name>`.
set -euo pipefail
cd "$(dirname "$0")/.."
REMOVE=0; [[ "${1:-}" == "--remove" ]] && { REMOVE=1; shift; }
ROOT=$(realpath "${1:?which codebase? e.g. scripts/install-service.sh ~/code/shop}")
PORT=${2:-4378}
NAME=$(basename "$ROOT" | tr -c 'A-Za-z0-9_-' '-' | sed 's/-*$//')
UNIT="wallplan-$NAME.service"
UNIT_DIR="$HOME/.config/systemd/user"

if [[ $REMOVE == 1 ]]; then
  systemctl --user disable --now "$UNIT" || true
  rm -f "$UNIT_DIR/$UNIT"; systemctl --user daemon-reload
  echo "removed $UNIT (the map in $ROOT/wallplan is kept)"; exit 0
fi

command -v cargo >/dev/null || { echo "needs Rust: https://rustup.rs"; exit 1; }
cargo build --release -q -p wallplan
mkdir -p "$HOME/.local/bin"
install -m 755 target/release/wallplan "$HOME/.local/bin/wallplan"
W="$HOME/.local/bin/wallplan"

echo "mapping $ROOT"
"$W" map "$ROOT" --no-serve | grep -E "^(ASSIGNMENT|LINKS|VIEW)" || true

mkdir -p "$UNIT_DIR"
cat > "$UNIT_DIR/$UNIT" <<UNIT
[Unit]
Description=wallplan map of $ROOT
After=network-online.target
Wants=network-online.target

[Service]
ExecStartPre=-$W refresh "$ROOT"
ExecStart=$W serve "$ROOT" --lan --stay --no-open --port $PORT
Restart=on-failure
RestartSec=5
Environment=PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin

[Install]
WantedBy=default.target
UNIT
systemctl --user daemon-reload
systemctl --user enable --now "$UNIT"
# start at boot, without anyone logged in
loginctl enable-linger "$USER" 2>/dev/null || sudo loginctl enable-linger "$USER" || echo "note: run 'sudo loginctl enable-linger $USER' so it starts at boot"
sleep 2
IP=$(ip route get 10.255.255.255 2>/dev/null | grep -o 'src [0-9.]*' | cut -d' ' -f2 || hostname -I | cut -d' ' -f1)
echo
echo "wallplan is running: open http://$IP:$PORT from any device on your network"
echo "if a firewall is on, allow the port for your network only, e.g.: sudo ufw allow from 192.168.0.0/16 to any port $PORT proto tcp"
