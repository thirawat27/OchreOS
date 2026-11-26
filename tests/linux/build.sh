#!/bin/sh
# Build the static Linux test programs on the host and copy them to the
# data disk (build/home-<arch>.img, /home/linux/) so the Terminal can run
# them. The binaries stay in build/linux-<arch>/ and are never committed.
#
#   tests/linux/build.sh [x86_64|aarch64|all]
#
# Needs: musl-tools (musl-gcc), gcc, gcc-aarch64-linux-gnu with
# libc6-dev-arm64-cross (static glibc), the Rust targets
# x86_64-unknown-linux-musl and aarch64-unknown-linux-musl, mtools.
# busybox-static (x86_64 only) is copied too when installed.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
arches=${1:-all}
[ "$arches" = all ] && arches="x86_64 aarch64"

for arch in $arches; do
    out="$root/build/linux-$arch"
    mkdir -p "$out"
    case $arch in
    x86_64)
        musl-gcc -static -O2 -o "$out/ltest" "$here/ltest.c" -lpthread
        musl-gcc -static-pie -fPIE -O2 -o "$out/ltest-pie" "$here/ltest.c" -lpthread
        gcc -static -O2 -o "$out/ltest-glibc" "$here/ltest.c" -lpthread
        ;;
    aarch64)
        aarch64-linux-gnu-gcc -static -O2 -o "$out/ltest-glibc" "$here/ltest.c" -lpthread
        ;;
    *)
        echo "unknown arch $arch" >&2
        exit 1
        ;;
    esac
    target="$arch-unknown-linux-musl"
    (cd "$here/rtest" && CARGO_TARGET_DIR="$root/build/linux-target" \
        RUSTFLAGS="-C linker=rust-lld -C link-self-contained=yes -C target-feature=+crt-static" \
        cargo build --release --quiet --target "$target")
    cp "$root/build/linux-target/$target/release/rtest" "$out/rtest"
    if [ "$arch" = x86_64 ] && [ -x /bin/busybox ] && file -L /bin/busybox | grep -q "statically linked"; then
        cp /bin/busybox "$out/busybox"
    fi
    img="$root/build/home-$arch.img"
    if [ ! -f "$img" ]; then
        echo "no data disk $img yet: run 'cargo gom build --arch $arch' (or run/test) first" >&2
        exit 1
    fi
    spec="$img@@1048576"
    mmd -i "$spec" ::/linux 2>/dev/null || true
    for f in "$out"/*; do
        mcopy -o -i "$spec" "$f" "::/linux/$(basename "$f")"
    done
    echo "installed $(ls "$out" | tr '\n' ' ')into $img:/linux"
done
