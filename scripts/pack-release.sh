#!/usr/bin/env bash
# Make the files of a release from an app that scripts/bundle-mac.sh --release built and scripts/notarize.sh had checked.
#
#   scripts/pack-release.sh <Millryte.app> <where to put them>
#
#   Millryte-v<version>-macos.zip              what the app downloads
#   Millryte-v<version>-macos.zip.sha256       its sum
#   Millryte-v<version>-macos.built-from.json  every commit and version that it was built from
#
# It uploads nothing. It stops if the app was built from another commit than the one checked out here, or from another list of
# tools; if that commit is not on main of Millryte's own repository at GitHub, or did not set the version; and at whatever an
# update would not take.
#
# An app of which a licence is missing is not packed: it may not be given to others. PRIVATE=1 packs it for our own Macs. The names of
# the files then say "private", and no Millryte looks for such a name.
#
# NOT_NOTARIZED=1 is for trying it, also in a copy: it leaves out Apple's check, main is then that of `origin`, and the names of the
# files say so.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
[[ $# == 2 && -d "$1" && -d "$2" ]] || fail "see the top of this file"
APP="$(cd "$1" && pwd)" OUT="$(cd "$2" && pwd)"
[[ "${APP##*/}" == Millryte.app ]] || fail "the app has to be called Millryte.app"
BIN="$APP/Contents/MacOS/Millryte" FROM="$APP/Contents/Resources/built-from.json"

# Where the app looks for new versions, too: see src/update/release.rs. `origin` can be somebody's own copy.
MAIN=https://github.com/devergehq/millryte

# Before anything in it is run.
RULE='anchor apple generic and identifier "au.com.deverge.millryte" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "X5QKPRCC72"'
codesign --verify --deep --strict -R="$RULE" "$APP" 2>/dev/null || fail "it is not whole, or not signed by Deverge"

[[ -f "$FROM" ]] || fail "it was not built with --release"
[[ "$("$BIN" --updates-itself)" == true ]] || fail "it does not update itself"
! LC_ALL=C grep -aq MILLRYTE_TEST "$BIN" || fail "it is a debug build"

WHY="$(not_for_others "$FROM")" || exit 64
[[ -z "$WHY" || "${PRIVATE:-}" == 1 ]] || fail "$WHY"
ZIP="$("$BIN" --zip-name)"
[[ "${PRIVATE:-}" != 1 ]] || ZIP="${ZIP%.zip}-private.zip"
if [[ "${NOT_NOTARIZED:-}" == 1 ]]; then
  NAME="${ZIP%.zip}-not-notarized.zip" MAIN="$(git -C "$ROOT" remote get-url origin)"
else
  NAME="$ZIP"
  # The app itself has to say it, whatever was run before. The first asks for Apple's answer inside the app: with it, a Mac needs no
  # internet to see that Apple has checked it.
  xcrun stapler validate "$APP" >/dev/null 2>&1 && codesign --verify -R=notarized "$APP" 2>/dev/null \
    || fail "Apple has not checked it: scripts/notarize.sh"
fi

one_commit "$ROOT"
COMMIT="$(git -C "$ROOT" rev-parse HEAD)"
[[ "$(field "$FROM" commit)" == "$COMMIT" ]] || fail "it was built from $(field "$FROM" commit), and here is $COMMIT"
VERSION="$(package_version < "$ROOT/Cargo.toml")"
for SAYS in "$(field "$FROM" version)" "$(field "$APP/Contents/Info.plist" CFBundleShortVersionString)"; do
  [[ "$SAYS" == "$VERSION" ]] || fail "it says that it is $SAYS, and here is $VERSION"
done
on_main "$ROOT" "$MAIN" "$COMMIT"
# So a version is one commit and no other, whoever packs it and wherever. A merge has several parents, and one of them can be the
# commit that set it.
for BEFORE in $(git -C "$ROOT" rev-parse "HEAD^@"); do
  [[ "$(git -C "$ROOT" show "$BEFORE:Cargo.toml" | package_version)" != "$VERSION" ]] \
    || fail "version $VERSION is older than this commit. A release needs a number of its own, set in its last commit"
done
# The commit has the list, so this can only differ if somebody made the app in another way.
LIST="$ROOT/resources/tools.json"
N="$(field "$LIST" tools)"
[[ "$(field "$FROM" tools)" == "$N" ]] || fail "it has other tools than the list"
for ((i = 0; i < N; i++)); do
  for WHAT in name version commit repository; do
    [[ "$(field "$FROM" "tools.$i.$WHAT")" == "$(field "$LIST" "tools.$i.$WHAT")" ]] || fail "it has other tools than the list"
  done
done
no_traces "$APP"

FILES=("${NAME%.zip}.built-from.json" "$NAME" "$NAME.sha256")
for F in "${FILES[@]}"; do [[ ! -e "$OUT/$F" ]] || fail "$OUT/$F is there already, and is not replaced"; done

# In a folder of its own on the same disk. The real names come last, and the sum after the zip: without it nobody takes the zip.
TMP="$(mktemp -d "$OUT/.packing.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
trap 'exit 130' INT TERM HUP
cp "$FROM" "$TMP/${FILES[0]}"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$TMP/$NAME"
(cd "$TMP" && shasum -a 256 "$NAME" > "$NAME.sha256")
mkdir "$TMP/unpacked"
"$BIN" --accepts "$TMP/$NAME" "$TMP/unpacked" || fail "the updater would not take it"
for F in "${FILES[@]}"; do ln "$TMP/$F" "$OUT/$F" || fail "$OUT/$F cannot be written"; echo "$OUT/$F"; done
