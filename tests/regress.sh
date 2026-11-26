#!/usr/bin/env bash
# Full regression run: prepares every fixture the acceptance scripts need
# (USB sticks, local HTTP/HTTPS servers and certificates, the IPv6 test peer,
# the Linux and Windows test programs) and runs every check on both
# architectures, one QEMU at a time.
#
#   tests/regress.sh [x86_64|aarch64|all] [--only <name>[,<name>...]]
#
# Results go to build/regress/summary.txt; screenshots to build/regress/*.png
# (plus contact sheets build/regress/sheet-<arch>.png when python3-PIL is
# installed). Exit status is the number of failed checks.
#
# Host tools: qemu-system-*, mtools, mkfs.fat, fsck.fat, e2fsprogs, openssl,
# python3; optional: musl-tools / gcc-aarch64-linux-gnu / Rust musl targets
# (Linux programs), gcc-mingw-w64-x86-64 (Windows programs), a DOOM IWAD.
# The mouse scripts use absolute pointer coordinates, so they run on AArch64
# (virtio-tablet); x86_64 runs the keyboard-driven ones.
set -u
cd "$(dirname "$0")/.."
root=$PWD
arches=${1:-all}
[ "$arches" = all ] && arches="x86_64 aarch64"
only=""
[ "${2:-}" = --only ] && only=",${3:-},"
out=$root/build/regress
mkdir -p "$out"
summary=$out/summary.txt
: > "$summary"
fails=0
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done; }
trap cleanup EXIT

log() { echo "$*" | tee -a "$summary"; }
want() { [ -z "$only" ] || [[ "$only" == *",$1,"* ]]; }

# run <arch> <name> <timeout> [VAR=value ...]
run() {
    local arch=$1 name=$2 timeout=$3
    shift 3
    want "$name" || return 0
    local t0=$SECONDS
    rm -f build/*.ppm
    if env "$@" cargo gom test --arch "$arch" --timeout "$timeout" > "$out/$arch-$name.log" 2>&1; then
        log "PASS  $arch  $name  ($((SECONDS - t0)) s)"
    else
        log "FAIL  $arch  $name  ($((SECONDS - t0)) s)  see build/regress/$arch-$name.log"
        cp build/serial-"$arch".log "$out/$arch-$name.serial.log" 2>/dev/null
        fails=$((fails + 1))
    fi
    for f in build/*.ppm; do
        [ -e "$f" ] || continue
        local b
        b=$(basename "$f" .ppm)
        python3 -c "from PIL import Image; Image.open('$f').save('$out/$arch-$name-$b.png')" 2>/dev/null || cp "$f" "$out/$arch-$name-$b.ppm"
    done
}

# check <name> <command...>: a host-side check after a QEMU run
check() {
    local name=$1
    shift
    want "${name%%:*}" || return 0
    if "$@" > "$out/check-$name.log" 2>&1; then log "PASS  host    $name"; else log "FAIL  host    $name  see build/regress/check-$name.log"; fails=$((fails + 1)); fi
}

cargo gom build --arch all > "$out/build.log" 2>&1 || { log "FAIL  build (see build/regress/build.log)"; exit 1; }
log "build ok ($(git rev-parse --short HEAD))"

# ---- fixtures ------------------------------------------------------------------------------
fx=$out/fixtures
rm -rf "$fx"
mkdir -p "$fx/www" "$fx/pki"

# Pages for the M15 browser check (the link is near the top-left of page 1).
cat > "$fx/www/index.html" <<'EOF'
<html><head><title>Ochre test page</title></head><body>
<p><a href="second.html">Go to the second page</a></p>
<h1>Hello from the host</h1><p>This page is served by python3 -m http.server.</p>
</body></html>
EOF
cat > "$fx/www/second.html" <<'EOF'
<html><head><title>Second page</title></head><body>
<h1>Second page</h1><p>The link worked.</p><p><a href="index.html">Back</a></p>
</body></html>
EOF
python3 -m http.server 8000 --bind 127.0.0.1 --directory "$fx/www" > "$fx/http.log" 2>&1 &
pids+=($!)

# HTTPS servers (tests/tls-*.txt)
sh tests/tls/make-certs.sh "$fx/pki" > /dev/null 2>&1
P=$fx/pki
tls() { local port=$1; shift; python3 tests/tls/server.py --port "$port" "$@" > "$fx/tls$port.log" 2>&1 & pids+=($!); }
tls 8443 --cert $P/good-ec.pem --key $P/good-ec.key
tls 8444 --cert $P/good-rsa.pem --key $P/good-rsa.key --tls 1.2
tls 8445 --cert $P/good-ec.pem --key $P/good-ec.key --tls 1.3
tls 8446 --cert $P/selfsigned.pem --key $P/selfsigned.key
tls 8447 --cert $P/expired.pem --key $P/expired.key
tls 8448 --cert $P/wrongname.pem --key $P/wrongname.key
tls 8080 --redirect-to https://10.0.2.2:8443/

app_bin() { # <arch> <app>
    local t
    if [ "$1" = x86_64 ]; then t=x86_64-unknown-linux-musl; else t=aarch64-unknown-none; fi
    echo "target/$t/release/$2.stripped"
}

for arch in $arches; do
    # Fresh ext4 data disk and FAT USB stick with /hello (an app) and /hello.txt.
    cargo gom disk --arch "$arch" --force > /dev/null 2>&1
    usb=build/usb-$arch.img
    rm -f "$usb"
    truncate -s 64M "$usb"
    mkfs.fat -F 32 -n OCHREUSB "$usb" > /dev/null
    mcopy -i "$usb" "$(app_bin "$arch" mines)" ::/hello
    echo "Hello from the USB stick" > "$fx/hello.txt"
    mcopy -i "$usb" "$fx/hello.txt" ::/hello.txt
    cargo gom put --arch "$arch" "$P/ca.pem" /certs/testca.pem > /dev/null 2>&1
    sh tests/linux/build.sh "$arch" > "$out/linux-build-$arch.log" 2>&1 || log "note  $arch  Linux test programs not built (see linux-build-$arch.log)"
    if [ "$arch" = x86_64 ]; then
        sh tests/win/build.sh --install > "$out/win-build.log" 2>&1 || log "note  x86_64  Windows test programs not built (see win-build.log)"
    else
        DISK=build/home-aarch64.img sh tests/win/build.sh --install > "$out/win-build-aarch64.log" 2>&1 || true
    fi
done

# ---- checks ------------------------------------------------------------------------------
for arch in $arches; do
    run "$arch" smoke 150 OCHRE_TEST_MARKERS="selftest: PASS"
    run "$arch" stress 200 OCHRE_TEST_SCRIPT=tests/stress-$arch.txt OCHRE_TEST_MARKERS="selftest: PASS" OCHRE_TEST_MARKERS_AFTER="stress: PASS"
    run "$arch" tls-terminal 200 OCHRE_TEST_SCRIPT=tests/tls-terminal.txt OCHRE_TEST_MARKERS="selftest: PASS" OCHRE_TEST_MARKERS_AFTER="8443/: certificate not trusted,8443/ -> 200"
    run "$arch" ipv6 150 OCHRE_TEST_SCRIPT=tests/ipv6.txt OCHRE_TEST_MARKERS="selftest: PASS,net: IPv6 SLAAC address fec0::"
    run "$arch" recovery-boot 150 OCHRE_BOOT_ENTRY=recovery OCHRE_TEST_SCRIPT=tests/recovery-boot.txt OCHRE_TEST_MARKERS="selftest: PASS,init: recovery mode"
    if [ "$arch" = x86_64 ]; then
        run x86_64 m8-save 150 OCHRE_TEST_SCRIPT=tests/m8-notepad-save-kbd.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run x86_64 m8-reboot 150 OCHRE_TEST_SCRIPT=tests/m8-after-reboot-kbd.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run x86_64 win-hello 150 OCHRE_TEST_SCRIPT=tests/win-hello-x86_64.txt OCHRE_TEST_MARKERS="selftest: PASS" OCHRE_TEST_MARKERS_AFTER="winrun: loaded"
        run x86_64 win-msgbox 150 OCHRE_TEST_SCRIPT=tests/win-msgbox-x86_64.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run x86_64 win-more 200 OCHRE_TEST_SCRIPT=tests/win-more-x86_64.txt OCHRE_TEST_MARKERS="selftest: PASS"
    else
        run aarch64 m8-save 150 OCHRE_TEST_SCRIPT=tests/m8-notepad-save.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 m8-reboot 150 OCHRE_TEST_SCRIPT=tests/m8-after-reboot.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 m9-screenshot 150 OCHRE_TEST_SCRIPT=tests/m9-screenshot.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 m11-usb-install 150 OCHRE_TEST_SCRIPT=tests/m11-install-from-usb.txt OCHRE_TEST_MARKERS="selftest: PASS,vfs: mounted usb0"
        run aarch64 m12-thai 150 OCHRE_TEST_SCRIPT=tests/thai-kedmanee.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 m15-browser 150 OCHRE_TEST_SCRIPT=tests/m15-browser-link.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 tls-browser 200 OCHRE_TEST_SCRIPT=tests/tls-browser.txt OCHRE_TEST_MARKERS="selftest: PASS"
        run aarch64 usb-hub 150 OCHRE_USB_HUB=1 OCHRE_TEST_SCRIPT=tests/usb-hub.txt OCHRE_TEST_MARKERS="selftest: PASS,usb-storage: usb0" OCHRE_TEST_MARKERS_AFTER="usb-storage: usb0 removed"
        run aarch64 win-files 150 OCHRE_TEST_SCRIPT=tests/win-files-aarch64.txt OCHRE_TEST_MARKERS="selftest: PASS"
        python3 tests/corrupt-fat.py --no-dirty build/usb-aarch64.img > /dev/null 2>&1
        run aarch64 recovery-pages 200 OCHRE_TEST_SCRIPT=tests/recovery-pages.txt OCHRE_TEST_MARKERS="selftest: PASS"
        check "recovery-pages:usb-clean" fsck.fat -n build/usb-aarch64.img
        run aarch64 power-screen 150 OCHRE_TEST_SCRIPT=tests/power-screen.txt OCHRE_TEST_MARKERS="selftest: PASS"
    fi
    if want doom-music && debugfs -R 'ls /Games' "build/home-$arch.img?offset=1048576" 2>/dev/null | grep -qi '\.wad'; then
        run "$arch" doom-music 200 OCHRE_AUDIO_WAV=build/doom-$arch.wav OCHRE_TEST_SCRIPT=tests/doom-music.txt OCHRE_TEST_MARKERS="selftest: PASS" OCHRE_TEST_MARKERS_AFTER="doom: music playing,doom: music volume 0"
        check "doom-music:audio-$arch" python3 tests/musiccheck.py "build/doom-$arch.wav"
    fi
    check "smoke:e2fsck-$arch" e2fsck -fn "build/home-$arch.img?offset=1048576"
done

# Contact sheets for a quick visual review.
python3 - "$out" <<'EOF' 2>/dev/null
import glob, os, sys
from PIL import Image, ImageDraw
out = sys.argv[1]
for arch in ("x86_64", "aarch64"):
    files = sorted(glob.glob(os.path.join(out, arch + "-*.png")))
    if not files:
        continue
    tw, th, cols = 480, 300, 3
    rows = (len(files) + cols - 1) // cols
    sheet = Image.new("RGB", (cols * tw, rows * (th + 18)), "white")
    d = ImageDraw.Draw(sheet)
    for i, f in enumerate(files):
        x, y = (i % cols) * tw, (i // cols) * (th + 18)
        sheet.paste(Image.open(f).convert("RGB").resize((tw, th)), (x, y + 18))
        d.text((x + 4, y + 3), os.path.basename(f)[:-4], fill="black")
    sheet.save(os.path.join(out, "sheet-%s.png" % arch))
EOF

log "---- $fails failed"
exit $fails
