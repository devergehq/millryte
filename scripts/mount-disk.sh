#!/bin/bash
# Mounts the disk of a test, not shown in the Finder: scripts/mount-disk.sh <device> <folder>
#
# The only place that does. macOS's disk service mounts, too, but in a folder on a drive that is mounted without owners it asks
# for the administrator's password on the screen, and waits for ever. /sbin/mount has only the user's own rights: it works or it
# says no. A no stops the test. Nothing here may ask, and there is no second way.
set -euo pipefail
[[ $# == 2 && "$1" == /dev/disk* && -d "$2" ]] || { echo "mount-disk.sh </dev/disk...> <folder>" >&2; exit 64; }
within="$(dirname "$0")/within.pl"
no() { echo "macOS does not mount the disk of this test in $2 with the user's own rights: $3. Set TMPDIR to a folder on another drive." >&2; exit 1; }
kind="$(perl "$within" 20 /sbin/fstyp "$1" 2>&1)" || no "$1" "$2" "${kind:-it has no file system that is known}"
said="$(perl "$within" 20 /sbin/mount -t "$kind" -o nobrowse,nosuid,nodev "$1" "$2" 2>&1)" || no "$1" "$2" "${said:-no reason given}"
# Not only its word for it: a test would go on in the folder below.
[[ "$(stat -f %d "$2")" != "$(stat -f %d "$2/..")" ]] || no "$1" "$2" "nothing is there afterwards"
