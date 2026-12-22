#!/usr/bin/env bash
# Fetches libmpv and its small runtime dependencies for Debian/Ubuntu WITHOUT installing
# anything system-wide (no sudo): downloads the .deb packages with `apt-get download` and
# extracts them into a private directory. Baham Bin loads libmpv dynamically at runtime, so
# pointing CINEMA_LIBMPV_PATH / LD_LIBRARY_PATH at the extracted copy is enough.
#
# Usage:  scripts/fetch-libmpv.sh [dest-dir]      (default: ~/.local/share/baham-bin/libmpv)
# Then:   source scripts/libmpv-env.sh [dest-dir]  before starting the app / tests.
set -euo pipefail

DEST="${1:-$HOME/.local/share/baham-bin/libmpv}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "This helper needs apt-get and dpkg-deb (Debian/Ubuntu). On other systems install libmpv with your package manager (e.g. 'brew install mpv' or 'dnf install mpv-libs')." >&2
  exit 1
fi

mkdir -p "$DEST"
cd "$WORK"
# `apt-get download` resolves the candidate version; optional packages may not exist everywhere.
for pkg in libmpv2 libmpv1 mpv liblua5.2-0 libmujs3 libsixel1 libsndio7.0 libxpresent1 libva-wayland2 libva-x11-2; do
  apt-get download "$pkg" >/dev/null 2>&1 || true
done

shopt -s nullglob
debs=( *.deb )
if [ "${#debs[@]}" -eq 0 ]; then
  echo "No packages could be downloaded (offline?). Install 'libmpv2' (or 'libmpv1') manually." >&2
  exit 1
fi
for d in "${debs[@]}"; do dpkg-deb -x "$d" "$DEST"; done

LIBDIR=""
for c in "$DEST"/usr/lib/x86_64-linux-gnu "$DEST"/usr/lib/aarch64-linux-gnu "$DEST"/usr/lib; do
  if [ -e "$c/libmpv.so.2" ] || [ -e "$c/libmpv.so.1" ]; then LIBDIR="$c"; break; fi
done
if [ -z "$LIBDIR" ]; then
  echo "Extracted packages but libmpv.so.{1,2} was not found under $DEST" >&2
  exit 1
fi
if [ ! -e "$DEST/MPV_LOCATION" ]; then
  echo "libmpv extracted to $DEST/usr/lib/..." >/dev/null
  echo "LIBDIR=$LIBDIR" > "$DEST/MPV_LOCATION"
fi
echo "libmpv is ready in $DEST"
echo "Run:  export CINEMA_LIBMPV_PATH=$(ls "$LIBDIR"/libmpv.so.* | head -1)"
echo "      export LD_LIBRARY_PATH=$LIBDIR\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}"
