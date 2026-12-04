#!/bin/sh
set -eu

if [ "$#" -lt 5 ]; then
    echo "usage: $0 NAME SIZE_MIB MINIROOTFS TOOL_ARCHIVE PACKAGES..." >&2
    exit 2
fi
name=$1
size=$2
archive=$(realpath "$3")
tools=$4
[ "$tools" = - ] || tools=$(realpath "$tools")
shift 4
case "$name" in ''|*[!a-z0-9-]*) echo "invalid image name: $name" >&2; exit 2 ;; esac
[ -d "$name" ] || { echo "missing image overlay: $name" >&2; exit 2; }
PATH="$PATH:/usr/sbin:/sbin"
export PATH
for command in fakeroot cpio gzip tar timeout qemu-system-riscv64 truncate mkfs.ext4; do
    command -v "$command" >/dev/null 2>&1 || { echo "missing command: $command" >&2; exit 1; }
done

stage=$(mktemp -d "$(pwd)/build/rootfs.XXXXXX")
output=$(mktemp -d "$(pwd)/build/output.XXXXXX")
trap 'rm -rf "$stage" "$output" build/$name-rootfs.ext4.part' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# Fakeroot carries numeric ownership without changing the host workspace's owners.
# Archive timestamps are unnecessary for images and may be unsupported on symlinks.
FAKEROOTDONTTRYCHOWN=1
export FAKEROOTDONTTRYCHOWN
initramfs="$(pwd)/build/$name-setup-initramfs.gz"
export initramfs
fakeroot sh -eu -c '
    tar -xpmf "$1" -C "$2"
    cp -R "$3/." "$2/"
    cp -R "$4/." "$2/"
    [ "$5" = - ] || tar -xpmf "$5" -C "$2"
    mkdir -p "$2/usr/local/bin"
    cp ../../stepper/dist/stepper.linux_riscv64 "$2/usr/local/bin/stepper"
    chmod 755 "$2/usr/local/bin/stepper"
    stage=$2
    shift 5
    printf "%s\n" "$@" > "$stage/etc/guest-packages"
    cd "$stage"
    chown -R 0:0 .
    find . -print0 | cpio --null --quiet -o -H newc | gzip -1 > "$initramfs"
' sh "$archive" "$stage" "$(pwd)/guest" "$(pwd)/$name" "$tools" "$@"

# Preparation has no terminal input; serial output goes directly to its log.
# Keep QEMU in the terminal's process group so Ctrl-C reaches it through make.
# A stalled guest gets a bounded shutdown before the timeout forcibly kills QEMU.
if ! timeout --foreground -k 5 300 qemu-system-riscv64 \
    -machine virt -m 512M -smp 1 -display none -monitor none -no-reboot \
    -serial "file:build/$name-image-setup.log" \
    -bios build/fw_dynamic.bin -kernel build/linux -initrd build/$name-setup-initramfs.gz \
    -append 'console=ttyS0,115200 rdinit=/sbin/guest-prepare riscv_isa_fallback panic=-1' \
    -netdev user,id=net -device virtio-net-device,netdev=net \
    -fsdev "local,id=output,path=$output,security_model=none" \
    -device virtio-9p-device,fsdev=output,mount_tag=output \
    < /dev/null; then
    echo "QEMU image preparation failed; see build/vms/build/$name-image-setup.log" >&2
    tail -20 build/$name-image-setup.log >&2
    exit 1
fi
if [ ! -f "$output/complete" ] || [ -f "$output/failed" ]; then
    echo "Guest image preparation failed; see build/vms/build/$name-image-setup.log" >&2
    tail -20 build/$name-image-setup.log >&2
    exit 1
fi

# Population needs no host mount; the resulting root remains writable in the VM.
rm -rf "$stage"
mkdir -p "$stage"
fakeroot sh -eu -c '
    tar -xpmf "$1" -C "$2"
    truncate -s "${4}M" "$3"
    mkfs.ext4 -q -F -m 0 -O ^has_journal -d "$2" "$3"
' sh "$output/rootfs.tar" "$stage" "$(pwd)/build/$name-rootfs.ext4.part" "$size"
mv "build/$name-rootfs.ext4.part" "build/$name-rootfs.ext4"
echo "Prepared $size MiB writable $name guest image."
