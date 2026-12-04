#!/usr/bin/env bash
set -euo pipefail

# Converts an existing Kubuntu installation into a headless Linux server
# while keeping GRUB and Windows dual-boot completely intact.

if [[ $EUID -ne 0 ]]; then
  echo "Run with sudo: sudo bash $0"
  exit 1
fi

echo "[1/5] Switching boot target to headless CLI (multi-user.target)..."
systemctl set-default multi-user.target
systemctl disable sddm.service || true

echo "[2/5] Installing & enabling OpenSSH server..."
apt-get update -y
apt-get install -y openssh-server ufw curl git build-essential pkg-config libssl-dev
systemctl enable --now ssh

echo "[3/5] Disabling sleep/suspend and lid-close sleep for 24/7 server uptime..."
mkdir -p /etc/systemd/logind.conf.d
cat <<'EOF' >/etc/systemd/logind.conf.d/99-headless-server.conf
[Login]
HandleLidSwitch=ignore
HandleLidSwitchExternalPower=ignore
HandleLidSwitchDocked=ignore
IdleAction=ignore
EOF
systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
systemctl restart systemd-logind || true

echo "[4/5] Configuring firewall (SSH + Dump Relay port 8787)..."
ufw allow OpenSSH
ufw allow 8787/tcp
ufw --force enable

echo "[5/5] Ensuring GRUB dual-boot menu stays visible (5s timeout)..."
if [[ -f /etc/default/grub ]]; then
  sed -i 's/^GRUB_TIMEOUT_STYLE=.*/GRUB_TIMEOUT_STYLE=menu/' /etc/default/grub || true
  sed -i 's/^GRUB_TIMEOUT=.*/GRUB_TIMEOUT=5/' /etc/default/grub || true
  update-grub || true
fi

echo ""
echo "Done! Reboot to boot into headless Linux (Windows stays selectable in GRUB)."
echo "Tip: If you ever want the KDE desktop back temporarily, run: sudo systemctl start sddm"
