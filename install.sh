#!/bin/sh
# camrelay installer: downloads the right binary, installs it as a service that starts on boot.
#
#   curl -fsSL https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080
#   wget -qO- https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080   # OpenWrt
#
# Usage: install.sh [PORT] [LISTEN_IP]     install or upgrade (config is kept; without PORT an
#                                          existing install keeps its address, new ones use 8080)
#        install.sh uninstall [--purge]    remove (keeps /etc/camrelay unless --purge)
# Env:   CAMRELAY_VERSION=v0.1.0           pin a release (default: latest)
#        CAMRELAY_BASE_URL=http://...      download from a mirror / local server instead of GitHub
#
# Works on Debian/Ubuntu (systemd) and OpenWrt (procd), on x86_64, aarch64, armv7 and mipsel.

set -eu
# Hardened servers often use umask 077: the binary would become root-only and the service
# (which runs as its own unprivileged user) could not execute it.
umask 022

REPO="kaseru/camrelay"
VERSION="${CAMRELAY_VERSION:-latest}"
CONF_DIR="/etc/camrelay"

say() { printf '%s\n' "$*"; }
die() { printf 'camrelay install: %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" = 0 ] || die "run as root (sudo sh install.sh ...)"

# ---------------------------------------------------------------- platform

if [ -f /etc/openwrt_release ] && [ -f /etc/rc.common ]; then
	INIT=procd
	BIN=/usr/bin/camrelay
elif command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
	INIT=systemd
	BIN=/usr/local/bin/camrelay
else
	die "unsupported system: need systemd (Debian/Ubuntu) or OpenWrt"
fi

little_endian() {
	# 6th byte of an ELF header: 1 = little endian
	b=$(dd if=/bin/sh bs=1 skip=5 count=1 2>/dev/null | od -An -tu1 | tr -d ' \n')
	[ "$b" = 1 ]
}

detect_arch() {
	case "$(uname -m)" in
		x86_64 | amd64) echo x86_64 ;;
		aarch64 | arm64) echo aarch64 ;;
		armv7* | armv8l) echo armv7 ;;
		mips)
			if little_endian; then echo mipsel; else die "big-endian MIPS is not supported"; fi
			;;
		*) die "unsupported CPU: $(uname -m)" ;;
	esac
}

# ---------------------------------------------------------------- services

stop_service() {
	if [ "$INIT" = systemd ]; then
		systemctl stop camrelay 2>/dev/null || true
	elif [ -x /etc/init.d/camrelay ]; then
		/etc/init.d/camrelay stop 2>/dev/null || true
	fi
}

write_systemd() {
	cat >/etc/systemd/system/camrelay.service <<EOF
[Unit]
Description=camrelay - Dahua NVR to phone browser relay
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=$BIN --listen $LISTEN --config $CONF_DIR/config.json
Restart=always
RestartSec=2
DynamicUser=yes
ConfigurationDirectory=camrelay
ConfigurationDirectoryMode=0700
UMask=0077
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectClock=yes
ProtectHostname=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectProc=invisible
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
MemoryMax=256M

[Install]
WantedBy=multi-user.target
EOF
	# "Update" on the admin page: the service is sandboxed and cannot replace its own binary, so it
	# creates $CONF_DIR/update-request and this root helper runs `camrelay self-update` (which downloads
	# and checks the release itself, then restarts the service).
	cat >/etc/systemd/system/camrelay-update.path <<EOF
[Unit]
Description=camrelay - watch for update requests from the admin page

[Path]
PathExists=$CONF_DIR/update-request

[Install]
WantedBy=multi-user.target
EOF
	cat >/etc/systemd/system/camrelay-update.service <<EOF
[Unit]
Description=camrelay - install the latest release

[Service]
Type=oneshot
ExecStart=$BIN self-update --config $CONF_DIR/config.json
EOF
	rm -f "$CONF_DIR/update-request"
	systemctl daemon-reload
	systemctl enable camrelay >/dev/null 2>&1
	systemctl enable --now camrelay-update.path >/dev/null 2>&1 || say "warning: update helper not enabled"
	systemctl restart camrelay
}

write_procd() {
	cat >/etc/init.d/camrelay <<EOF
#!/bin/sh /etc/rc.common
# Written by camrelay install.sh. Logs: logread -e camrelay (RAM only, never flash).
START=99
STOP=10
USE_PROCD=1

start_service() {
	mkdir -p $CONF_DIR
	chmod 700 $CONF_DIR
	procd_open_instance
	procd_set_param command $BIN --listen $LISTEN --config $CONF_DIR/config.json
	procd_set_param respawn 3600 5 0
	procd_set_param stderr 1
	procd_close_instance
}
EOF
	chmod 755 /etc/init.d/camrelay
	# keep settings across firmware upgrades
	grep -qx "$CONF_DIR/" /etc/sysupgrade.conf 2>/dev/null || echo "$CONF_DIR/" >>/etc/sysupgrade.conf
	/etc/init.d/camrelay enable
	/etc/init.d/camrelay stop >/dev/null 2>&1 || true
	/etc/init.d/camrelay start
}

# ---------------------------------------------------------------- uninstall

if [ "${1:-}" = uninstall ]; then
	stop_service
	if [ "$INIT" = systemd ]; then
		systemctl disable --now camrelay-update.path 2>/dev/null || true
		systemctl disable camrelay 2>/dev/null || true
		rm -f /etc/systemd/system/camrelay.service /etc/systemd/system/camrelay-update.path \
			/etc/systemd/system/camrelay-update.service
		systemctl daemon-reload
	else
		/etc/init.d/camrelay disable 2>/dev/null || true
		rm -f /etc/init.d/camrelay
		sed -i "\#^$CONF_DIR/\$#d" /etc/sysupgrade.conf 2>/dev/null || true
	fi
	rm -f "$BIN"
	if [ "${2:-}" = --purge ]; then
		rm -rf "$CONF_DIR" /var/lib/private/camrelay
		say "camrelay removed, settings deleted."
	else
		say "camrelay removed. Settings kept in $CONF_DIR (use 'uninstall --purge' to delete)."
	fi
	exit 0
fi

# ---------------------------------------------------------------- arguments

# Upgrade without arguments (e.g. from the admin page's instructions): keep the current address.
if [ -z "${1:-}" ]; then
	if [ "$INIT" = systemd ]; then UNIT=/etc/systemd/system/camrelay.service; else UNIT=/etc/init.d/camrelay; fi
	OLD=$(sed -n 's/.* --listen \([^ ]*\) .*/\1/p' "$UNIT" 2>/dev/null | head -n 1)
	case "$OLD" in
		*:[0-9]*) set -- "${OLD##*:}" "${OLD%:*}" ;;
	esac
fi

PORT="${1:-8080}"
case "$PORT" in
	'' | *[!0-9]*) die "port must be a number, e.g.: sh install.sh 8080" ;;
esac
if [ "$PORT" -lt 1 ] || [ "$PORT" -gt 65535 ]; then die "port must be 1-65535"; fi

IP="${2:-}"
if [ -z "$IP" ]; then
	if [ "$INIT" = procd ]; then
		# Router: only the LAN side, so the WAN never sees it.
		IP=$(uci -q get network.lan.ipaddr 2>/dev/null | cut -d/ -f1)
		[ -n "$IP" ] || IP=0.0.0.0
	else
		IP=0.0.0.0
	fi
fi
LISTEN="$IP:$PORT"

# ---------------------------------------------------------------- download

ARCH=$(detect_arch)
if [ -n "${CAMRELAY_BASE_URL:-}" ]; then
	BASE="$CAMRELAY_BASE_URL"
elif [ "$VERSION" = latest ]; then
	BASE="https://github.com/$REPO/releases/latest/download"
else
	BASE="https://github.com/$REPO/releases/download/$VERSION"
fi

fetch() { # url file
	if command -v curl >/dev/null 2>&1; then
		curl -fsSL -o "$2" "$1"
	elif command -v wget >/dev/null 2>&1; then
		wget -q -O "$2" "$1"
	elif command -v uclient-fetch >/dev/null 2>&1; then
		uclient-fetch -q -O "$2" "$1"
	else
		die "need curl or wget"
	fi
}

TMP=$(mktemp -d 2>/dev/null || echo /tmp/camrelay-install.$$)
mkdir -p "$TMP"
trap 'rm -rf "$TMP"' EXIT INT TERM

say "Downloading camrelay ($ARCH, $VERSION)..."
if ! fetch "$BASE/camrelay-$ARCH" "$TMP/camrelay"; then
	if [ "$INIT" = procd ]; then
		die "download failed. If HTTPS is missing: opkg update && opkg install ca-bundle libustream-mbedtls"
	fi
	die "download failed: $BASE/camrelay-$ARCH"
fi
if fetch "$BASE/SHA256SUMS" "$TMP/SHA256SUMS" 2>/dev/null && command -v sha256sum >/dev/null 2>&1; then
	want=$(grep " camrelay-$ARCH\$" "$TMP/SHA256SUMS" | cut -d' ' -f1)
	got=$(sha256sum "$TMP/camrelay" | cut -d' ' -f1)
	if [ -z "$want" ] || [ "$want" != "$got" ]; then die "checksum mismatch, download corrupted"; fi
fi
chmod 755 "$TMP/camrelay"
NEW_VERSION=$("$TMP/camrelay" --version 2>/dev/null) || die "downloaded binary does not run on this machine"

# Explain why an unprivileged user (the service runs as one) cannot execute the binary.
diagnose_exec() {
	say "The service runs as an unprivileged user, and that user cannot run $BIN. Checks:"
	say "  umask of this shell: $(umask)"
	p="$BIN"
	while [ "$p" != / ]; do
		say "  $(stat -c '%A %U:%G %n' "$p" 2>/dev/null)"
		p=$(dirname "$p")
	done
	if command -v findmnt >/dev/null 2>&1 && findmnt -no OPTIONS -T "$BIN" | grep -qw noexec; then
		say "  mount $(findmnt -no TARGET -T "$BIN") has 'noexec': programs there cannot run"
	fi
	say "Every folder above needs 'x' for others (e.g. drwxr-xr-x), the file needs r-x for others,"
	say "and the mount must not have 'noexec'."
}

# ---------------------------------------------------------------- install

UPGRADE=no
[ -x "$BIN" ] && UPGRADE=yes
stop_service
mkdir -p "$(dirname "$BIN")"
# cp + mv: never leave a half-written binary
cp "$TMP/camrelay" "$BIN.new" && chmod 755 "$BIN.new" && mv -f "$BIN.new" "$BIN"
if [ "$INIT" = systemd ]; then write_systemd; else write_procd; fi

sleep 1
if [ "$INIT" = systemd ]; then
	if command -v runuser >/dev/null 2>&1 && ! runuser -u nobody -- "$BIN" --version >/dev/null 2>&1; then
		diagnose_exec
		die "service cannot start (see the checks above)"
	fi
	systemctl is-active --quiet camrelay || die "service did not start; see: journalctl -u camrelay -n 50"
else
	pidof camrelay >/dev/null 2>&1 || die "service did not start; see: logread -e camrelay"
fi

SHOW_IP="$IP"
if [ "$IP" = 0.0.0.0 ]; then
	SHOW_IP=$(hostname -I 2>/dev/null | cut -d' ' -f1)
	[ -n "$SHOW_IP" ] || SHOW_IP="<this-machine-ip>"
fi

say ""
if [ "$UPGRADE" = yes ]; then say "Upgraded: $NEW_VERSION (settings kept)"; else say "Installed: $NEW_VERSION"; fi
say "Running now and starts automatically on boot."
say ""
say "  Open:      http://$SHOW_IP:$PORT"
[ "$UPGRADE" = no ] && say "  First run: open it from the local network to create the admin account."
if [ "$INIT" = systemd ]; then
	say "  Logs:      journalctl -u camrelay -f"
else
	say "  Logs:      logread -e camrelay"
fi
say "  Remove:    sh install.sh uninstall"
say ""
say "Do not port-forward this port to the Internet: put HTTPS (Cloudflare Tunnel or a reverse proxy) in front."
