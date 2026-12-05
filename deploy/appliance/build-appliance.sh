#!/bin/bash
# Build a bootable VM appliance (qcow2) for the cluster dashboard.
#
# Requirements (build host, root):
#   debootstrap, qemu-utils, parted, e2fsprogs, util-linux (losetup)
#   network access to the Debian mirror
#
# Usage:
#   sudo BINARY=target/release/pve-gateway DIST=ui/dist \
#        deploy/appliance/build-appliance.sh /tmp/cluster-dashboard.qcow2
#
# The image boots with DHCP, runs the console setup wizard on tty1, and then
# starts the dashboard on port 8088. The browser wizard at /setup stays
# available for reconfiguration.
set -euo pipefail

OUT="${1:-cluster-dashboard.qcow2}"
BINARY="${BINARY:-target/release/pve-gateway}"
DIST="${DIST:-ui/dist}"
SUITE="${SUITE:-bookworm}"
MIRROR="${MIRROR:-http://deb.debian.org/debian}"
SIZE="${SIZE:-8G}"
HERE="$(cd "$(dirname "$0")" && pwd)"

[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }
[ -x "$BINARY" ] || { echo "gateway binary not found: $BINARY" >&2; exit 1; }
[ -d "$DIST" ] || { echo "UI dist not found: $DIST" >&2; exit 1; }

WORK="$(mktemp -d)"
RAW="$WORK/appliance.raw"
MNT="$WORK/root"
LOOP=""
cleanup() {
  set +e
  mountpoint -q "$MNT/proc" && umount "$MNT/proc"
  mountpoint -q "$MNT/sys" && umount "$MNT/sys"
  mountpoint -q "$MNT/dev" && umount "$MNT/dev"
  mountpoint -q "$MNT" && umount "$MNT"
  [ -n "$LOOP" ] && losetup -d "$LOOP"
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "==> creating $SIZE raw disk"
truncate -s "$SIZE" "$RAW"
parted -s "$RAW" mklabel msdos
parted -s "$RAW" mkpart primary ext4 1MiB 100%
parted -s "$RAW" set 1 boot on
LOOP="$(losetup --find --show --partscan "$RAW")"
mkfs.ext4 -q -L dashboard "${LOOP}p1"
mkdir -p "$MNT"
mount "${LOOP}p1" "$MNT"

echo "==> debootstrap $SUITE"
debootstrap --variant=minbase --include=systemd,systemd-sysv,iproute2,ca-certificates,curl,openssh-server,linux-image-amd64,grub-pc,initramfs-tools,jq \
  "$SUITE" "$MNT" "$MIRROR"

echo "==> installing dashboard"
install -d "$MNT/opt/cluster-dashboard" "$MNT/usr/local/sbin" "$MNT/etc/cluster-dashboard" \
           "$MNT/var/lib/cluster-dashboard" "$MNT/data"
install -m 0755 "$BINARY" "$MNT/opt/cluster-dashboard/pve-gateway"
cp -a "$DIST" "$MNT/opt/cluster-dashboard/dist"

install -m 0755 "$HERE/../common/console-setup.sh"       "$MNT/usr/local/sbin/cluster-dashboard-setup"
install -m 0755 "$HERE/../common/network-apply.sh"       "$MNT/usr/local/sbin/cluster-dashboard-network"
install -m 0755 "$HERE/../common/cluster-bootstrap.sh"   "$MNT/usr/local/sbin/cluster-dashboard-cluster"

install -m 0644 "$HERE/../common/cluster-dashboard.service" \
                "$MNT/etc/systemd/system/cluster-dashboard.service"
install -m 0644 "$HERE/../common/cluster-dashboard-firstboot.service" \
                "$MNT/etc/systemd/system/cluster-dashboard-firstboot.service"
ln -sf /etc/systemd/system/cluster-dashboard.service \
       "$MNT/etc/systemd/system/multi-user.target.wants/cluster-dashboard.service"
ln -sf /etc/systemd/system/cluster-dashboard-firstboot.service \
       "$MNT/etc/systemd/system/multi-user.target.wants/cluster-dashboard-firstboot.service"

cat > "$MNT/etc/fstab" <<'FSTAB'
LABEL=dashboard / ext4 errors=remount-ro 0 1
FSTAB
echo "dashboard" > "$MNT/etc/hostname"
printf '127.0.0.1 localhost\n127.0.1.1 dashboard\n' > "$MNT/etc/hosts"

# DHCP on the first interface; the wizard can replace this with static config.
cat > "$MNT/etc/systemd/network/10-dhcp.network" <<'NET'
[Match]
Name=e*
[Network]
DHCP=yes
NET
ln -sf /lib/systemd/system/systemd-networkd.service \
       "$MNT/etc/systemd/system/multi-user.target.wants/systemd-networkd.service"
ln -sf /lib/systemd/system/systemd-resolved.service \
       "$MNT/etc/systemd/system/multi-user.target.wants/systemd-resolved.service" || true

mount --bind /dev  "$MNT/dev"
mount -t proc proc "$MNT/proc"
mount -t sysfs sys "$MNT/sys"

chroot "$MNT" /bin/bash -c '
  set -e
  export DEBIAN_FRONTEND=noninteractive
  apt-get update
  systemctl enable systemd-networkd systemd-resolved cluster-dashboard cluster-dashboard-firstboot
  # serial console for headless hypervisors
  sed -i "s/^GRUB_CMDLINE_LINUX=.*/GRUB_CMDLINE_LINUX=\"console=tty0 console=ttyS0,115200n8\"/" /etc/default/grub || true
  echo "GRUB_SERIAL_COMMAND=\"serial --unit=0 --speed=115200\"" >> /etc/default/grub || true
  echo "GRUB_TERMINAL=\"console serial\"" >> /etc/default/grub || true
  grub-install --target=i386-pc "'"$LOOP"'"
  update-initramfs -u -k all
  update-grub
  apt-get clean
'

echo "==> converting to qcow2"
umount "$MNT/dev" "$MNT/proc" "$MNT/sys" "$MNT"
losetup -d "$LOOP"; LOOP=""
qemu-img convert -f raw -O qcow2 "$RAW" "$OUT"
qemu-img info "$OUT" | sed 's/^/    /'
echo "==> appliance ready: $OUT"
