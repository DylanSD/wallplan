#!/bin/sh
# Installs wallplan from the wallplan hub at @BASE@:
#   curl -fsSL @BASE@/wallplan/download.sh | bash
# It picks the build for this machine, checks its checksum, and puts it in ~/.local/bin (WALLPLAN_BIN_DIR to change).
set -eu
BASE="@BASE@"
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) T=macos-arm64 ;;
  Darwin-x86_64) T=macos-x86_64 ;;
  Linux-x86_64) T=linux-x86_64 ;;
  Linux-aarch64 | Linux-arm64) T=linux-arm64 ;;
  *) echo "wallplan: there's no build for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac
DEST="${WALLPLAN_BIN_DIR:-$HOME/.local/bin}"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "wallplan: downloading the $T build from $BASE"
if ! curl -fsSL "$BASE/wallplan/bin/$T" -o "$TMP/wallplan"; then
  echo "wallplan: the hub has no $T build yet. On a $T machine with wallplan, run: wallplan nas publish-binary" >&2
  exit 1
fi
WANT=$(curl -fsSL "$BASE/wallplan/bin/$T.sha256" | cut -d' ' -f1)
if command -v sha256sum >/dev/null 2>&1; then GOT=$(sha256sum "$TMP/wallplan" | cut -d' ' -f1)
else GOT=$(shasum -a 256 "$TMP/wallplan" | cut -d' ' -f1); fi
if [ "$WANT" != "$GOT" ]; then
  echo "wallplan: the download doesn't match its checksum; not installing" >&2
  exit 1
fi

mkdir -p "$DEST"
chmod 755 "$TMP/wallplan"
mv -f "$TMP/wallplan" "$DEST/wallplan"
echo "wallplan: installed $("$DEST/wallplan" --version) to $DEST/wallplan"

# where the NAS is (the key is per device and never handed out here)
CONF="$HOME/.config/wallplan"
mkdir -p "$CONF"
chmod 700 "$CONF"
[ -f "$CONF/nasd-url" ] || echo "@NAS_URL@" > "$CONF/nasd-url"

case ":$PATH:" in
  *":$DEST:"*) ;;
  *) echo "wallplan: add $DEST to your PATH, e.g.  echo 'export PATH=\"$DEST:\$PATH\"' >> ~/.zshrc" ;;
esac
if [ ! -f "$CONF/nasd-key" ] && [ -z "${NASD_KEY:-}" ]; then
  echo
  echo "To share maps with your other devices, this one needs a NAS key. Ask for one on the NAS server"
  echo "(nasd key add <device> --root projects/wallplan), then save it with:"
  echo "  (umask 077; pbpaste > $CONF/nasd-key)      # on a Mac, after copying the key"
fi
echo
echo "Try it: cd into a codebase and run  wallplan map"
