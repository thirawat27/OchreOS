#!/bin/sh
# Build the Windows test programs for winrun with MinGW-w64 into build/win/
# and (optionally, with --install) copy them to /win on the x86_64 data disk.
#   apt install gcc-mingw-w64-x86-64 e2fsprogs
set -e
cd "$(dirname "$0")/../.."
CC=${CC:-x86_64-w64-mingw32-gcc}
mkdir -p build/win
for p in hello files input more; do
    $CC -O2 -o build/win/$p.exe tests/win/$p.c
done
$CC -O2 -mwindows -o build/win/msgbox.exe tests/win/msgbox.c
# more.c again, calling msvcrt's printf / sscanf directly instead of MinGW's own.
$CC -O2 -D__USE_MINGW_ANSI_STDIO=0 -o build/win/more-ms.exe tests/win/more.c
# The same hello world against the Universal CRT (api-ms-win-crt-*.dll imports).
if $CC -print-file-name=libucrt.a | grep -q /; then
    $CC -O2 -o build/win/hello-ucrt.exe tests/win/hello.c -mcrtdll=ucrt 2>/dev/null || true
fi
echo "built: $(ls build/win/*.exe | tr '\n' ' ')"

# The only step that knows the data disk's format: copy the programs to
# /home/win on the ext4 data disk (DISK=build/home-<arch>.img selects the
# architecture, default x86_64) with `cargo gom put`, which uses debugfs.
install_to_disk() {
    disk=${DISK:-build/home-x86_64.img}
    case "$disk" in
    *aarch64*) arch=aarch64 ;;
    *) arch=x86_64 ;;
    esac
    cargo gom put --arch "$arch" build/win/*.exe /win/
    echo "copied to /home/win on build/home-$arch.img"
}

if [ "$1" = "--install" ]; then
    install_to_disk
fi
