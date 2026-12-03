#!/bin/sh
# Forgets Sikemux's package repository once the package is gone, since its
# source names a key file that went with it, and stops the update socket.
set -e
case "$1" in
  remove | purge)
    rm -f /etc/apt/sources.list.d/sikemux.sources
    if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
      systemctl disable --now sikemux-update.socket >/dev/null 2>&1 || true
      systemctl daemon-reload >/dev/null 2>&1 || true
    fi
    ;;
esac
