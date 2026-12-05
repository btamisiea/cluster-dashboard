#!/bin/bash
# Build a bootable live ISO that runs the cluster dashboard.
#
# Requirements (build host, root): live-build, xorriso, squashfs-tools,
# network access to the Debian mirror.
#
# Usage:
#   sudo BINARY=target/release/pve-gateway DIST=ui/dist \
#        deploy/iso/build-iso.sh
#
# Boot it on any x86 machine or attach it to a VM. It brings up DHCP, shows
# the console setup wizard on tty1, then serves the dashboard on :8088. The
# browser wizard remains at http://<address>:8088/setup.
set -euo pipefail

BINARY="${BINARY:-target/release/pve-gateway}"
DIST="${DIST:-ui/dist}"
SUITE="${SUITE:-bookworm}"
HERE="$(cd "$(dirname "$0")" && pwd)"
BUILD="$HERE/build"

[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }
[ -x "$BINARY" ] || { echo "gateway binary not found: $BINARY" >&2; exit 1; }
[ -d "$DIST" ] || { echo "UI dist not found: $DIST" >&2; exit 1; }
command -v lb >/dev/null || { echo "install live-build first" >&2; exit 1; }

rm -rf "$BUILD"
mkdir -p "$BUILD"/config/includes.chroot/opt/cluster-dashboard \
         "$BUILD"/config/includes.chroot/usr/local/sbin \
         "$BUILD"/config/includes.chroot/etc/systemd/system \
         "$BUILD"/config/includes.chroot/data \
         "$BUILD"/config/includes.chroot/var/lib/cluster-dashboard

install -m 0755 "$BINARY" "$BUILD/config/includes.chroot/opt/cluster-dashboard/pve-gateway"
cp -a "$DIST" "$BUILD/config/includes.chroot/opt/cluster-dashboard/dist"

install -m 0755 "$HERE/../common/console-setup.sh"     "$BUILD/config/includes.chroot/usr/local/sbin/cluster-dashboard-setup"
install -m 0755 "$HERE/../common/network-apply.sh"     "$BUILD/config/includes.chroot/usr/local/sbin/cluster-dashboard-network"
install -m 0755 "$HERE/../common/cluster-bootstrap.sh" "$BUILD/config/includes.chroot/usr/local/sbin/cluster-dashboard-cluster"
install -m 0644 "$HERE/../common/cluster-dashboard.service" \
                "$BUILD/config/includes.chroot/etc/systemd/system/cluster-dashboard.service"
install -m 0644 "$HERE/../common/cluster-dashboard-firstboot.service" \
                "$BUILD/config/includes.chroot/etc/systemd/system/cluster-dashboard-firstboot.service"

# live-build hook: enable services and autologin root on tty1 so the console
# wizard is what the operator sees after boot.
mkdir -p "$BUILD/config/hooks/live"
cat > "$BUILD/config/hooks/live/0100-dashboard.hook.chroot" <<'HOOK'
#!/bin/sh
set -e
systemctl enable cluster-dashboard.service cluster-dashboard-firstboot.service
systemctl enable systemd-networkd.service
mkdir -p /etc/systemd/system/getty@tty1.service.d
cat > /etc/systemd/system/getty@tty1.service.d/autologin.conf <<'CONF'
[Service]
ExecStart=
ExecStart=-/sbin/agetty --autologin root --noclear %I $TERM
CONF
HOOK
chmod 0755 "$BUILD/config/hooks/live/0100-dashboard.hook.chroot"

cd "$BUILD"
lb config \
  --distribution "$SUITE" \
  --archive-areas "main" \
  --debian-installer false \
  --bootappend-live "boot=live components console=tty0 console=ttyS0,115200n8" \
  --iso-application "Cluster dashboard" \
  --iso-volume "CLUSTER_DASHBOARD"
lb build

ISO=$(ls -1 "$BUILD"/live-image-*.hybrid.iso 2>/dev/null | head -1 || true)
[ -n "$ISO" ] || { echo "no ISO produced" >&2; exit 1; }
echo "==> ISO ready: $ISO"
