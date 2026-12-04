#!/usr/bin/env bash
set -euo pipefail

# Builds and installs dump-server as a systemd service on Ubuntu/Kubuntu Linux.
# Run from the root of the dump repository: sudo bash deploy/install-dump-server.sh

if [[ $EUID -ne 0 ]]; then
  echo "Run with sudo: sudo bash $0"
  exit 1
fi

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_USER="${SUDO_USER:-$USER}"
BUILD_HOME="$(eval echo "~${BUILD_USER}")"

if ! sudo -u "$BUILD_USER" bash -lc 'command -v cargo >/dev/null 2>&1 || [[ -x "$HOME/.cargo/bin/cargo" ]]'; then
  echo "[1/4] Installing Rust toolchain for ${BUILD_USER}..."
  sudo -u "$BUILD_USER" bash -lc 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y'
fi

echo "[2/4] Building dump-server (release)..."
sudo -u "$BUILD_USER" bash -lc "source \"${BUILD_HOME}/.cargo/env\" 2>/dev/null || true; cd \"${REPO_DIR}\" && cargo build --release -p dump-server"

echo "[3/4] Installing binary and systemd service..."
install -m 0755 "${REPO_DIR}/target/release/dump-server" /usr/local/bin/dump-server
id -u dump >/dev/null 2>&1 || useradd --system --home /var/lib/dump --shell /usr/sbin/nologin dump
mkdir -p /var/lib/dump
chown -R dump:dump /var/lib/dump
chmod 750 /var/lib/dump

install -m 0644 "${REPO_DIR}/deploy/dump-server.service" /etc/systemd/system/dump-server.service
systemctl daemon-reload
systemctl enable --now dump-server

echo "[4/4] Done! Checking service status and bootstrap ROOT code..."
sleep 2
systemctl status dump-server --no-pager -l || true
echo ""
echo "First-boot ROOT redeem code (if newly initialized):"
journalctl -u dump-server -n 25 --no-pager | grep -E "CODE:|ROOT-" || echo "Run 'sudo journalctl -u dump-server -f' or mint a code with: sudo -u dump DUMP_DB=/var/lib/dump/dump_server.db /usr/local/bin/dump-server mint-root"
