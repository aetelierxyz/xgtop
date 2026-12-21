#!/bin/sh
set -eu

REPO="${XGTOP_REPO:-aetelierxyz/xgtop}"
PREFIX="${XGTOP_PREFIX:-$HOME/.local/bin}"
TAG="${XGTOP_TAG:-latest}"
HELPER_DIR=/usr/local/libexec/xgtop
CONFIG=/etc/xgtop/helper.toml

with_helper=0
for arg in "$@"; do
  case "$arg" in
    --with-helper) with_helper=1 ;;
    *) echo "xgtop: unknown option $arg" >&2; exit 2 ;;
  esac
done

case "$(uname -s)" in
  Linux) ;;
  *) echo "xgtop: Linux only, found $(uname -s)" >&2; exit 1 ;;
esac

case "$(uname -m)" in
  aarch64|arm64) arch=aarch64 ;;
  x86_64|amd64)  arch=x86_64 ;;
  *) echo "xgtop: no prebuilt binary for $(uname -m); build with cargo install --git https://github.com/${REPO} --locked xgtop" >&2; exit 1 ;;
esac
target="${arch}-unknown-linux-gnu"

if [ -n "${XGTOP_BASE:-}" ]; then
  base="$XGTOP_BASE"
elif [ "$TAG" = latest ]; then
  base="https://github.com/${REPO}/releases/latest/download"
else
  base="https://github.com/${REPO}/releases/download/${TAG}"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fetch() {
  echo "xgtop: downloading $1"
  curl -fsSL "${base}/$1" -o "${tmp}/$1"
  curl -fsSL "${base}/$1.sha256" -o "${tmp}/$1.sha256"
  echo "xgtop: verifying checksum"
  ( cd "$tmp" && sha256sum -c "$1.sha256" )
}

fetch "xgtop-${target}"
mkdir -p "$PREFIX"
install -m 0755 "${tmp}/xgtop-${target}" "${PREFIX}/xgtop"
echo "xgtop: installed to ${PREFIX}/xgtop"

if [ "$with_helper" = 1 ]; then
  fetch "xgtop-helper-${target}"
  if [ "$(id -u)" = 0 ]; then
    as_root=""
  else
    as_root=sudo
  fi
  user="${SUDO_USER:-$(id -un)}"
  $as_root groupadd -f -r xgtop
  $as_root install -d -m 0755 "$HELPER_DIR"
  $as_root install -o root -g xgtop -m 4750 "${tmp}/xgtop-helper-${target}" "${HELPER_DIR}/xgtop-helper"
  echo "xgtop: installed ${HELPER_DIR}/xgtop-helper as root:xgtop 4750"
  if [ ! -e "$CONFIG" ]; then
    $as_root install -d -m 0755 "$(dirname "$CONFIG")"
    printf 'offset_max_mhz = 0\noffset_min_mhz = -200\nallow_uids = []\nallow_locked = false\n' > "${tmp}/helper.toml"
    $as_root install -o root -g root -m 0644 "${tmp}/helper.toml" "$CONFIG"
    echo "xgtop: wrote ${CONFIG}"
  fi
  if [ "$user" != root ]; then
    $as_root usermod -a -G xgtop "$user"
    echo "xgtop: added ${user} to group xgtop, log in again to use clock control"
  fi
fi

case ":${PATH}:" in
  *":${PREFIX}:"*) ;;
  *) echo "xgtop: add ${PREFIX} to PATH" ;;
esac
