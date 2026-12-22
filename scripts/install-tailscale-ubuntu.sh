#!/usr/bin/env bash
# Installs the official Tailscale package on Ubuntu (needs root) and enables the tailscaled
# service. Baham Bin uses Tailscale only through the read-only CLI (status/ip/ping/netcheck);
# it never stores Tailscale credentials or changes the tailnet.
#
# Usage:
#   sudo bash scripts/install-tailscale-ubuntu.sh
#   sudo tailscale up        # then open the printed URL in a browser to log in to your tailnet
#   tailscale status         # should list this machine with a 100.x.y.z address
#
# Package source: Tailscale's official apt repository. pkgs.tailscale.com is blocked on some
# networks (CloudFront "Request blocked"), so the USTC mirror of the same repository is used by
# default. Point TAILSCALE_APT_BASE at the official URL (or another mirror of it) to override:
#   sudo TAILSCALE_APT_BASE=https://pkgs.tailscale.com/stable/ubuntu bash scripts/install-tailscale-ubuntu.sh
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "Run as root: sudo bash $0" >&2
  exit 1
fi

. /etc/os-release
VERSION="${VERSION_CODENAME:-${UBUNTU_CODENAME:-}}"
if [ -z "$VERSION" ]; then echo "Cannot detect the Ubuntu codename from /etc/os-release" >&2; exit 1; fi

BASE="${TAILSCALE_APT_BASE:-https://mirrors.ustc.edu.cn/tailscale/ubuntu}"
OFFICIAL="https://pkgs.tailscale.com/stable/ubuntu"
KEYRING=/usr/share/keyrings/tailscale-archive-keyring.gpg
LIST=/etc/apt/sources.list.d/tailscale.list
export DEBIAN_FRONTEND=noninteractive

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "[1/5] signing keyring (${BASE})"
if curl -fsSL -o "$TMP/keyring.deb" "$BASE/pool/tailscale-archive-keyring_1.35.181_all.deb" 2>/dev/null; then
  dpkg-deb -x "$TMP/keyring.deb" "$TMP/kr"
  install -D -m 0644 "$TMP/kr/usr/share/keyrings/tailscale-archive-keyring.gpg" "$KEYRING"
elif curl -fsSL -o "$TMP/keyring.gpg" "$OFFICIAL/$VERSION.noarmor.gpg" 2>/dev/null; then
  install -D -m 0644 "$TMP/keyring.gpg" "$KEYRING"
else
  echo "Could not download the Tailscale archive keyring from $BASE or $OFFICIAL" >&2
  exit 1
fi
echo "      key fingerprint: $(gpg --show-keys --with-colons --with-fingerprint "$KEYRING" 2>/dev/null | awk -F: '/^fpr:/{print $10; exit}')"

echo "[2/5] apt source -> $BASE $VERSION main"
printf 'deb [signed-by=%s] %s %s main\n' "$KEYRING" "$BASE" "$VERSION" > "$LIST"
chmod 0644 "$LIST"

echo "[3/5] apt-get update (Tailscale repository only)"
apt-get update -q \
  -o Dir::Etc::sourcelist="sources.list.d/tailscale.list" \
  -o Dir::Etc::sourceparts=- \
  -o APT::Get::List-Cleanup=0

echo "[4/5] apt-get install tailscale"
apt-get install -y -q --no-install-recommends tailscale

echo "[5/5] enable tailscaled.service"
systemctl enable --now tailscaled
systemctl is-active tailscaled
/usr/bin/tailscale version | head -n 1

echo
echo "Tailscale is installed. Next steps (as your normal user):"
echo "  sudo tailscale up      # log in via the URL it prints (browser on any device)"
echo "  tailscale status       # shows this machine and its 100.x.y.z tailnet address"
echo "Then start a Host Session in Baham Bin with binding mode 'Auto' or 'Tailscale'."
