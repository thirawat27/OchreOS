#!/bin/sh
# Damage the ext4 /home data disk (MBR, partition at 1 MiB) with debugfs, to
# test the Repair & Recovery app's ext4 check and repair (and the check at
# startup with --errors):
#
#   sh tests/corrupt-ext4.sh build/home-aarch64.img           # found by "Check disk"
#   sh tests/corrupt-ext4.sh --errors build/home-aarch64.img  # repaired at startup
#
# Damage: wrong free block / inode counts in the superblock and group 0, a
# wrong link count on /Documents/welcome.txt, a file without a name
# (/Documents/lost-file.txt is written, then unlinked without dropping its
# link), a block marked in use that no file uses. --errors also sets the
# superblock's error flag. Afterwards `e2fsck -fn "IMAGE?offset=1048576"`
# reports the problems; after the repair it is clean, and the lost file is
# in /lost+found as #<inode>.
set -e
errors=0
if [ "$1" = "--errors" ]; then
    errors=1
    shift
fi
[ $# -eq 1 ] || { echo "usage: corrupt-ext4.sh [--errors] IMAGE" >&2; exit 2; }
spec="$1?offset=1048576"
blocks=$(debugfs -R "stats" "$spec" 2>/dev/null | awk -F: '/^Block count:/ {gsub(/ /,"",$2); print $2}')
cmds=$(mktemp)
data=$(mktemp)
echo "This file lost its name; the disk check moved it to /lost+found." > "$data"
debugfs -w -R "write $data /Documents/lost-file.txt" "$spec" > /dev/null 2>&1
{
    echo "ssv free_blocks_count 1234"
    echo "ssv free_inodes_count 99"
    echo "set_bg 0 free_blocks_count 7"
    echo "set_bg 0 checksum calc"
    echo "sif /Documents/welcome.txt links_count 3"
    echo "unlink /Documents/lost-file.txt"
    echo "setb $((blocks - 50)) 4"
    [ $errors -eq 1 ] && echo "ssv state 3"
    true
} > "$cmds"
debugfs -w -f "$cmds" "$spec" > /dev/null 2>&1
rm -f "$cmds" "$data"
e2fsck -fn "$spec" 2>&1 | grep -v '^Pass\|^e2fsck' || true
