#!/usr/bin/env bash
# Builds the Linux guest that tests/virtual_machine.rs boots, in the folder
# given as the only argument: `kernel`, `initrd.img`, and `alpine.tar.gz`, an
# image layer to run containers with. Runs on Linux, and needs Docker, Go, a C
# compiler, make, cpio, unzip and debugfs.
#
# On Windows, set HCS_RS_LINUX_GUEST to the folder to run the Linux tests.
set -euo pipefail

# The kernel that WSL 2 uses, from the feed that WSL's own build uses.
kernel=6.18.64.2-1
sha256=14b26cde6ad4aa55b8fb1746197d91180b965326ffdd784b4876f4899213c9fe
feed=https://pkgs.dev.azure.com/shine-oss/wsl/_packaging/WslDependencies/nuget/v3/flat2
# Microsoft's guest agent for Linux is part of hcsshim.
hcsshim=59f2424f25284ce444e9d04e6751781b8a33caa9
alpine=alpine:3.22

mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

curl -fsSL --retry 3 -o kernel.zip \
    "$feed/microsoft.wsl.kernel/$kernel/microsoft.wsl.kernel.$kernel.nupkg"
echo "$sha256  kernel.zip" | sha256sum -c
unzip -q kernel.zip -d package
# The package has no permissions for its files.
chmod -R u+rwX package
cp "$(find package -type f -path '*x64*' -name kernel)" "$out/kernel"

# The driver that finds persistent memory. WSL's kernel has it as a module.
mkdir image modules
debugfs -R "rdump / modules" package/build/native/bin/x64/artifacts.vhd 2> debugfs.log
nfit=$(find modules -name 'nfit.ko*')
if [ -z "$nfit" ]; then
    cat debugfs.log
    find modules | grep -i 'nfit\|nvdimm\|pmem\|modules\.' || find modules | sed -n 1,50p
    echo "the kernel package has no nfit.ko" >&2
    exit 1
fi
cp "$nfit" image/nfit.ko

docker build -q -t hcs-rs-linux-guest -f - image <<EOF
FROM $alpine
RUN apk add --no-cache runc e2fsprogs
COPY nfit.ko /nfit.ko
EOF
container=$(docker create hcs-rs-linux-guest)
docker export "$container" | gzip > base.tar.gz
docker rm "$container" > /dev/null
# The image's own layer, to run containers with.
container=$(docker create "$alpine")
docker export "$container" | gzip > "$out/alpine.tar.gz"
docker rm "$container" > /dev/null

git init -q hcsshim
git -C hcsshim fetch -q --depth 1 https://github.com/microsoft/hcsshim "$hcsshim"
git -C hcsshim checkout -q FETCH_HEAD
make -C hcsshim BASE="$work/base.tar.gz" out/initrd.img
cp hcsshim/out/initrd.img "$out/"

cat > "$out/SOURCES.txt" <<EOF
kernel: Microsoft.WSL.Kernel $kernel (GPL-2.0). Its source and configuration
  (Microsoft/config-wsl) are the tag linux-msft-wsl-${kernel%-*} of
  https://github.com/microsoft/WSL2-Linux-Kernel
initrd.img: $alpine with runc and e2fsprogs
  (https://gitlab.alpinelinux.org/alpine/aports), nfit.ko from the kernel's
  package (GPL-2.0), and the guest agent from
  https://github.com/microsoft/hcsshim at $hcsshim (MIT)
EOF
ls -l "$out"
