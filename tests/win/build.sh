#!/bin/sh
# Build the Windows test programs for winrun with MinGW-w64 into build/win/
# and (optionally, with --install) copy them to /win on the x86_64 data disk.
#   apt install gcc-mingw-w64-x86-64 mtools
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
# /home/win (DISK=build/home-<arch>.img, default x86_64). Adjust here if
# /home changes filesystem.
install_to_disk() {
    img=${DISK:-build/home-x86_64.img}@@1048576
    mmd -i "$img" ::/win 2>/dev/null || true
    for f in build/win/*.exe; do
        mcopy -o -i "$img" "$f" ::/win/
    done
    echo "copied to /home/win on ${DISK:-build/home-x86_64.img}"
}

if [ "$1" = "--install" ]; then
    install_to_disk
fi
