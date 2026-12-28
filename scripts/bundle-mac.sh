#!/usr/bin/env bash
# Build Millryte and put Millryte.app together. Adapted from the scripts of Allele and Fini.
#
#   scripts/bundle-mac.sh --test <identifier> <table.json> <tools folder> <where to put it>
#   scripts/bundle-mac.sh --real <tools folder> <where to put it>
#   scripts/bundle-mac.sh --release <where to put it>
#
# --test makes a copy that shares nothing with the real app: its own identifier, ports and folder, from the table.
# --real is for whoever builds Millryte for themselves, with tools of their own: only with SIGN_ID=-, so that such an app is never
# taken for a release. PROFILE=release makes a release build.
# --release is the only way to one that we give out, and the only one that looks for new versions at GitHub and takes one from a
# file. It takes no programs: scripts/build-tools.sh builds those that resources/tools.json lists, and Millryte is built from a
# fresh copy of its commit. See "Making a release" in docs/app.md.
#
# SIGN_ID is the signing identity. The default is "Developer ID Application"; --release needs the certificate's fingerprint, because
# two can have one name. "-" is no certificate, to check a build without the key. The app then ends at its start: it runs only when
# it is signed with the company's certificate.
#
#   Contents/MacOS/Millryte                             the app
#   Contents/Helpers/millryte                           the command. Not in MacOS/, where it would be the same file
#   Contents/Helpers/launcher                           what the commands on PATH start. The app copies it out
#   Contents/Helpers/millryte-helper                    what finishes an update or takes it back. The app copies it out
#   Contents/Helpers/<tool>                             each tool of the table, from the tools folder
#   Contents/Library/LaunchAgents/<identifier>.plist    how macOS runs the app
#   Contents/Resources/millryte.json                    a copy of the table of tools that is built into the app, with the
#                                                       version each tool says it is
#   Contents/Resources/agent-tools.txt                  the tools that `millryte mcp` passes on to agents
#   Contents/Resources/mac-commands.txt                 the commands that may come from another Mac
#   Contents/Resources/built-from.json                  only with --release: every commit and version that it was built from
#   Contents/Resources/LICENSE, NOTICE                  Millryte's own
#   Contents/Resources/Licences.html                    the page that the menu opens. With --release it has the licences of
#                                                       everything inside, by scripts/notices.pl, and Licences-Rust.html beside it
#   Contents/Resources/Millryte.icns                    the icon. A test copy has one that says TEST
#
# If the licence of anything inside is missing or not decided on, a release is still built, for our own Macs. It says why it may not
# be given to others, on the page, in built-from.json and at the end, and scripts/pack-release.sh does not pack it for the public.
#
# A tool that is missing, or does not say its version, stops the build: the app could not tell a wrong one later.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REAL=au.com.deverge.millryte
. "$ROOT/scripts/release-lib.sh"

MODE="${1:-}"
case "$MODE" in
  --test) [[ $# == 5 ]] || fail "see the top of this file"
          ID="$2" TABLE="$3" TOOLS="$4" OUT="$5" ICON=icon-test
          [[ "$ID" != "$REAL" ]] || fail "a test must not use the real identifier" ;;
  --real) [[ $# == 3 ]] || fail "see the top of this file"
          [[ "${SIGN_ID:-}" == - ]] || fail "with programs from a folder it is no release, and is not signed as one: SIGN_ID=-"
          ID="$REAL" TABLE="$ROOT/resources/millryte.json" TOOLS="$2" OUT="$3" ICON=icon ;;
  --release) [[ $# == 2 ]] || fail "--release takes no tools: it builds those in resources/tools.json"
          [[ "${SIGN_ID:-}" =~ ^(-|[0-9A-F]{40})$ ]] \
            || fail "SIGN_ID has to be the certificate's fingerprint: security find-identity -v -p codesigning"
          ID="$REAL" TABLE="$ROOT/resources/millryte.json" TOOLS="" OUT="$2" ICON=icon PROFILE=release ;;
  *) fail "see the top of this file" ;;
esac
[[ "$ID" =~ ^[A-Za-z0-9.-]+$ ]] || fail "not an identifier: $ID"
[[ "$(field "$TABLE" identifier)" == "$ID" ]] || fail "$TABLE is for another identifier"

[[ -z "${UPDATES:-}" ]] || fail "UPDATES is no longer used: only --release makes an app that updates itself"
[[ -d "$OUT" ]] || fail "no folder $OUT"
APP="$OUT/Millryte.app"; C="$APP/Contents"

EMPTY="$(new_folder)" WORK="" UNFINISHED=""
# Only what this script made. An app that was not finished goes, too.
tidy() { rm -rf "$EMPTY" ${WORK:+"$WORK"}; [[ -z "$UNFINISHED" ]] || rm -rf "$APP"; }
trap tidy EXIT
trap 'exit 130' INT TERM HUP

if [[ "$MODE" == --release ]]; then
  [[ ! -e "$APP" ]] || fail "$APP is there already, and is not replaced"
  one_commit "$ROOT"
  COMMIT="$(git -C "$ROOT" rev-parse HEAD)"
  WORK="$(new_folder)"
  OWN="$WORK/own"; TOOLS="$WORK/tools"
  mkdir "$TOOLS" "$WORK/build" "$OWN"
  # A copy again, and from here on everything comes from it: no ignored file and nothing from an earlier build gets in.
  git clone -q --no-local --no-checkout --template= "$ROOT" "$OWN/src"
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null git -C "$OWN/src" checkout -q --detach "$COMMIT"
  ROOT="$OWN/src" TABLE="$OWN/src/resources/millryte.json"
  RUST_IS="$(rust_version "$ROOT")"; RUST="$(rust_folder "$RUST_IS")"
  "$ROOT/scripts/build-tools.sh" "$ROOT/resources/tools.json" "$RUST_IS" "$WORK/build" "$TOOLS"
fi

N="$(field "$TABLE" tools)" || fail "$TABLE has no tools"
for ((i = 0; i < N; i++)); do
  P="$(field "$TABLE" "tools.$i.program")" && field "$TABLE" "tools.$i.name" >/dev/null || fail "tool $i in $TABLE needs a program and a name"
  P="${P##*/}"
  [[ -f "$TOOLS/$P" ]] || fail "no $P in $TOOLS"
done

PROFILE="${PROFILE:-debug}"; FLAG=()
[[ "$PROFILE" == release ]] && FLAG=(--release)
rm -rf "$APP"
[[ "$MODE" != --release ]] || UNFINISHED=1
mkdir -p "$C/MacOS" "$C/Helpers" "$C/Resources" "$C/Library/LaunchAgents"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
BUILD="$(git -C "$ROOT" rev-list --count HEAD)"
sed -e "s/IDENTIFIER/$ID/; s/VERSION/$VERSION/; s/>BUILD</>$BUILD</" "$ROOT/resources/Info.plist" > "$C/Info.plist"
sed -e "s/IDENTIFIER/$ID/g" "$ROOT/resources/agent.plist" > "$C/Library/LaunchAgents/$ID.plist"
# macOS shows this name in its own messages.
[[ "$MODE" != --test ]] || plutil -replace CFBundleName -string "Millryte TEST" "$C/Info.plist"
plutil -lint -s "$C/Info.plist" "$C/Library/LaunchAgents/$ID.plist"
# Going back exchanges this version for the one before. A policy of its own could keep the helper from doing that, and then no
# release could repair it.
! plutil -extract NSUpdateSecurityPolicy raw "$C/Info.plist" >/dev/null 2>&1 \
  || fail "Info.plist has an NSUpdateSecurityPolicy, so this version could not be taken back"
cp "$TABLE" "$C/Resources/millryte.json"
cp "$ROOT/resources/agent-tools.txt" "$C/Resources/agent-tools.txt"
cp "$ROOT/resources/mac-commands.txt" "$C/Resources/mac-commands.txt"
cp "$ROOT/resources/$ICON.icns" "$C/Resources/Millryte.icns"
cp "$ROOT/LICENSE" "$ROOT/NOTICE" "$C/Resources"
if [[ "$MODE" != --release ]]; then
  # Nobody knows what the programs from a folder are made of.
  { echo '<!DOCTYPE html><meta charset="utf-8"><title>Millryte: licences</title><p>This is not a release. Only a release lists the licences of everything inside it. Millryte itself:<pre>'
    cat "$ROOT/NOTICE" "$ROOT/LICENSE" | sed -e 's/&/\&amp;/g; s/</\&lt;/g'; echo '</pre>'; } > "$C/Resources/Licences.html"
fi

for ((i = 0; i < N; i++)); do
  P="$(field "$TABLE" "tools.$i.program")"
  NAME="$(field "$TABLE" "tools.$i.name")"
  cp "$TOOLS/$(basename "$P")" "$C/$P"
  # Such as "floor 0.4.3". Asked in an empty home folder, so that it can reach nobody's data.
  SAYS="$(env -i HOME="$EMPTY" PATH=/usr/bin:/bin MILLRYTE_SAFE_MODE=1 "$C/$P" --version </dev/null)" \
    || fail "$NAME does not say its version"
  [[ "$SAYS" =~ ^[^[:space:]]+\ ([0-9]+\.[0-9]+\.[0-9]+[^[:space:]]*)$ ]] || fail "$NAME says its version is: $SAYS"
  # -replace also adds one that is not there.
  plutil -replace "tools.$i.version" -string "${BASH_REMATCH[1]}" "$C/Resources/millryte.json"
done

# The app uses the table that it is built with, so this comes after the versions. The one in Resources is a copy.
BUILT_IN="$(cd "$C/Resources" && pwd)/millryte.json"
BINS=(--bin millryte-app --bin millryte --bin launcher --bin millryte-helper)
if [[ "$MODE" == --release ]]; then
  echo "Millryte $VERSION, $COMMIT" >&2
  (cd "$ROOT" && clean "$OWN" "$RUST" MILLRYTE_UPDATES=1 MILLRYTE_TABLE="$BUILT_IN" \
    cargo build -q --release --locked --target-dir "$OWN/target" "${BINS[@]}")
  BIN="$OWN/target/release"
  inside "$ROOT" "$TOOLS/inside/millryte" clean "$OWN" "$RUST"
  /usr/bin/perl "$ROOT/scripts/notices.pl" "$TOOLS/inside" "${RUST%/bin}/share/doc/rust/COPYRIGHT-library.html" "$C/Resources" \
    > "$WORK/not-for-others" || fail "the licences cannot be collected"
  # Under the app's signature: the script that packs it can come hours later, and has only the app.
  printf '{\n  "version": "%s", "commit": "%s", "build": "%s",\n  "rust": "%s", "clang": "%s", "cargo_lock": "%s",\n  "not_for_others": %s,\n  "tools": %s\n}\n' \
    "$VERSION" "$COMMIT" "$BUILD" "$RUST_IS" "$(xcrun clang --version | sed -n '1s/.*(\(.*\)).*/\1/p')" "$(sum_of "$ROOT/Cargo.lock")" \
    "$(cat "$WORK/not-for-others")" "$(cat "$TOOLS/built-from.json")" > "$C/Resources/built-from.json"
  plutil -convert json -o /dev/null "$C/Resources/built-from.json"
else
  # Never taken from the environment: only a release updates itself.
  env -u MILLRYTE_UPDATES MILLRYTE_TABLE="$BUILT_IN" \
    cargo build --manifest-path "$ROOT/Cargo.toml" ${FLAG[@]+"${FLAG[@]}"} "${BINS[@]}"
  BIN="${CARGO_TARGET_DIR:-$ROOT/target}/$PROFILE"
fi
cp "$BIN/millryte-app" "$C/MacOS/Millryte"
cp "$BIN/millryte" "$C/Helpers/millryte"
cp "$BIN/launcher" "$C/Helpers/launcher"
cp "$BIN/millryte-helper" "$C/Helpers/millryte-helper"
# The hooks for tests can replace launchctl and kill the app. They are for debug builds only.
if [[ "$PROFILE" == release ]]; then
  for P in MacOS/Millryte Helpers/millryte Helpers/launcher Helpers/millryte-helper; do
    [[ "$(LC_ALL=C grep -ac MILLRYTE_TEST "$C/$P" || true)" == 0 ]] || fail "$P has hooks for tests in it"
  done
fi
# After everything is built, so that nothing that takes part in a build runs between two signatures.
STAMP=(); [[ "$PROFILE" != release ]] || STAMP=(--timestamp)
"$ROOT/scripts/sign-mac.sh" "$APP" ${STAMP[@]+"${STAMP[@]}"}
if [[ "$MODE" == --release ]]; then
  # Not every part goes through a compiler that replaces them.
  no_traces "$APP" "$WORK"
fi
UNFINISHED=""
[[ "$MODE" != --release ]] || not_for_others "$C/Resources/built-from.json" >&2
echo "$APP"
