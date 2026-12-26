#!/bin/bash
# Mounts the disk of a test, not shown in the Finder: scripts/mount-disk.sh <apfs|hfs> <device> <folder> [rdonly]
#
# The only place that does. macOS's disk service mounts, too, but in a folder on a drive that is mounted without owners it asks
# for the administrator's password on the screen, and waits for ever. /sbin/mount has only the user's own rights: it works or it
# says no. A no stops the test. Nothing here may ask, and there is no second way.
set -euo pipefail
# Whoever made the disk says what is on it: `fstyp` cannot read every disk, and answers 0 when it knows nothing.
[[ ($# == 3 || ($# == 4 && "$4" == rdonly)) && "$1" =~ ^(apfs|hfs)$ && "$2" == /dev/disk* && -d "$3" ]] || { echo "mount-disk.sh <apfs|hfs> </dev/disk...> <folder> [rdonly]" >&2; exit 64; }
within="$(dirname "$0")/within.pl"
no() { echo "macOS does not mount the disk of this test in $1 with the user's own rights: $2. Set TMPDIR to a folder on another drive." >&2; exit 1; }
# A compressed image needs rdonly, or macOS refuses it.
# noowners, as the disk service does it for an image: a new APFS disk belongs to root, and the test could not write to it.
said="$(perl "$within" 20 /sbin/mount -t "$1" -o nobrowse,noowners,nosuid,nodev${4:+,rdonly} "$2" "$3" 2>&1)" || no "$3" "${said:-no reason given}"
# Not only its word for it: a test would go on in the folder below.
[[ "$(stat -f %d "$3")" != "$(stat -f %d "$3/..")" ]] || no "$3" "nothing is there afterwards"
