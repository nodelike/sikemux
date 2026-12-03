#!/bin/sh
# The core keeps its secrets in /var/lib/sikemux, which only the group
# sikemux may enter, and runs setgid to it. Nobody joins the group, so the
# agents a person runs cannot read them.
set -e
getent group sikemux >/dev/null || groupadd --system sikemux
chgrp sikemux /usr/lib/sikemux/sikemux-host
chmod 2755 /usr/lib/sikemux/sikemux-host
install -d -o root -g sikemux -m 770 /var/lib/sikemux
install -d -o root -g root -m 755 /usr/local/lib/sikemux
if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
  systemctl daemon-reload >/dev/null 2>&1 || true
  systemctl enable --now sikemux-update.socket >/dev/null 2>&1 || true
fi
