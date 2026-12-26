#!/usr/bin/env bash
# Check the signed app as macOS runs it: registered with SMAppService, killed, quit, opened again, removed.
#
#   scripts/check-launchd.sh            # about a minute and a half
#
# It uses an identifier, ports and a folder of its own, with the stand-in as all four tools, and removes them at
# the end, also when a check fails. macOS may show "Background Items Added" once. It needs the signing identity.
# Do not run it where the menu bar of a person at work must not change.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ID="test.millryte.app-$$"
. "$ROOT/scripts/release-lib.sh"
DIR="$(new_folder)" || exit 1
JOB="gui/$(id -u)/$ID"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
FAILED=0
DEVICE=
ok() { echo "ok    $1"; }
no() { echo "FAIL  $1"; FAILED=1; }
that() { local what="$1"; shift; if "$@"; then ok "$what"; else no "$what"; fi; }
soon() { local n="$1"; shift; for ((k = 0; k < n * 5; k++)); do "$@" && return 0; sleep 0.2; done; return 1; }

APP="$DIR/Millryte.app"
M() { "$APP/Contents/Helpers/millryte" "$@"; }
finish() {
  # It may have been stopped while its folder was closed.
  if [[ -d "$DIR/home" ]]; then chmod 700 "$DIR/home"; fi
  if [[ -x "$APP/Contents/MacOS/Millryte" ]]; then "$APP/Contents/MacOS/Millryte" --unregister; fi
  soon 15 gone || launchctl bootout "$JOB"
  that "removed: macOS has no such job" gone
  # Both copies, while their files are still there.
  "$LSREGISTER" -u "$APP" 2>/dev/null
  "$LSREGISTER" -u "$DIR/changed/Millryte.app" 2>/dev/null
  # Its own disk image, if it was stopped while that was attached.
  if [[ "$DEVICE" == /dev/* ]]; then hdiutil detach -quiet -force "$DEVICE"; fi
  if [[ "$DIR" == */millryte.?????? ]]; then rm -rf "${DIR:?}"; fi
  [[ $FAILED == 0 ]] && echo "all passed" || echo "some failed"
  exit $FAILED
}
gone() { ! launchctl print "$JOB" >/dev/null 2>&1; }
pid() { launchctl print "$JOB" 2>/dev/null | sed -n 's/^[[:space:]]*pid = //p' | head -1; }
running() { [[ "$(M status --json 2>/dev/null | grep -c '"state": "running"')" == 4 ]]; }
new_app() { local p; p="$(pid)"; [[ -n "$p" && "$p" != "$OLD" ]]; }
no_pid() { [[ -z "$(pid)" ]]; }
ended() { ! kill -0 "$1" 2>/dev/null; }
tool_pids() { M status --json | sed -n 's/.*"pid": \([0-9]*\).*/\1/p'; }
trap finish EXIT

ENV="\"env\": { \"STAND_IN_APP\": \"$ID\" }"
cat > "$DIR/table.json" <<T
{ "identifier": "$ID", "home": "$DIR/home", "tools": [
  { "name": "drafting-desk", "title": "Drafting Desk", "port": 27341, "program": "Helpers/drafting-desk", $ENV },
  { "name": "review-desk", "title": "Review Desk", "port": 27777, "program": "Helpers/review-desk", $ENV },
  { "name": "floor", "title": "Floor", "port": 24777, "program": "Helpers/floor", $ENV },
  { "name": "rulebook", "title": "Rulebook", "port": 24778, "program": "Helpers/rulebook", $ENV } ] }
T
cargo build -q --manifest-path "$ROOT/Cargo.toml" --bin stand-in || { no "build"; exit 1; }
BIN="${CARGO_TARGET_DIR:-$ROOT/target}/debug"
mkdir "$DIR/tools"
for t in drafting-desk review-desk floor rulebook; do cp "$BIN/stand-in" "$DIR/tools/$t"; done
"$ROOT/scripts/bundle-mac.sh" --test "$ID" "$DIR/table.json" "$DIR/tools" "$DIR" >/dev/null || { no "bundle and sign"; exit 1; }

RULE="anchor apple generic and identifier \"$ID\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"X5QKPRCC72\""
that "signed as the agreement requires, for this identifier" codesign --verify -R="$RULE" "$APP"
that "the command does not pass for the app" eval '! codesign --verify -R="$RULE" "$APP/Contents/Helpers/millryte" 2>/dev/null'
ABOUT="$(codesign -dvv "$APP" 2>&1)"
that "hardened runtime" grep -q "flags=.*runtime" <<<"$ABOUT"
that "with no exceptions" eval '[[ -z "$(codesign -d --entitlements - --xml "$APP" 2>/dev/null)" ]]'

# From a disk image it must say so and leave nothing. Finder does not show this one. About one in six images can be
# written to, whatever its format says (macOS 26), and from such a one a test copy would really start.
mkdir "$DIR/disk" "$DIR/in" && ditto "$APP" "$DIR/in/Millryte.app"
# Once it is gone, its name may belong to somebody else's disk.
eject() { hdiutil detach -quiet "$DEVICE" 2>/dev/null && DEVICE=; }
image() {
  for ((n = 0; n < 8; n++)); do
    rm -f "$DIR/a.dmg"
    hdiutil create -quiet -srcfolder "$DIR/in" -format UDZO "$DIR/a.dmg" || return 1
    # In two steps: hdiutil mounts nothing in a folder on an external drive. The volume is on the last line.
    # TERM and HUP wait for it: ended in between, the script would not know which disk to remove.
    trap 'FAILED=1; exit 143' TERM HUP
    DEVICE="$(hdiutil attach -nomount "$DIR/a.dmg" | awk 'END { print $1 }')"
    trap - TERM HUP
    [[ "$DEVICE" == /dev/* ]] || return 1
    diskutil quiet mount -mountOptions nobrowse -mountPoint "$DIR/disk" "$DEVICE" || { soon 15 eject; return 1; }
    touch "$DIR/disk/x" 2>/dev/null || return 0
    soon 15 eject || return 1
  done
  return 1
}
if image; then
  SAYS="$("$DIR/disk/Millryte.app/Contents/MacOS/Millryte" 2>&1)"; CODE=$?
  soon 15 eject || no "the disk image is still mounted"
  that "on a disk image, it asks to be moved" eval '[[ $CODE == 1 && "$SAYS" == *"in your Applications folder"* ]]'
  that "and macOS was not told about that one" gone
  that "and it wrote nothing" test ! -e "$DIR/home"
else
  no "a disk image to try"
fi

# Changed after signing, it must end before macOS hears of it. (The program alone still passes the tools' check.)
mkdir "$DIR/changed" && ditto "$APP" "$DIR/changed/Millryte.app"
change() { sed -i '' 's/"Rulebook"/"Rulebock"/' "$1/Contents/Resources/millryte.json"; }
restore() { sed -i '' 's/"Rulebock"/"Rulebook"/' "$1/Contents/Resources/millryte.json"; }
change "$DIR/changed/Millryte.app"
SAYS="$("$DIR/changed/Millryte.app/Contents/MacOS/Millryte" 2>&1)"; CODE=$?
that "with a changed table, it ends and says why" eval '[[ $CODE == 1 && "$SAYS" == *"not as it was signed"* ]]'
# The app has its own table built in, so what is in this file makes no difference.
echo "not a table" > "$DIR/changed/Millryte.app/Contents/Resources/millryte.json"
SAYS="$("$DIR/changed/Millryte.app/Contents/MacOS/Millryte" 2>&1)"; CODE=$?
that "with a table that cannot be read, the same" eval '[[ $CODE == 1 && "$SAYS" == *"not as it was signed"* ]]'
that "and macOS was not told about it" gone

"$APP/Contents/MacOS/Millryte" || { no "opened by hand, it hands over to macOS"; exit 1; }
if soon 25 running; then ok "macOS runs it, and all four tools run"; else
  no "macOS runs it, and all four tools run"; cat "$DIR/home/logs/app.log"; exit 1
fi
SAYS="$("$APP/Contents/Helpers/millryte" status)"
that "it says that it is a test copy" grep -q "TEST COPY, not your real tools" <<<"$SAYS"
ABOUT="$(launchctl print "$JOB")"
that "the job names the sign-in service" grep -q "$ID.links" <<<"$ABOUT"
that "macOS gives it time to stop its tools" grep -q "exit timeout = 15" <<<"$ABOUT"
G="$(curl -s -m 5 -H "Host: review-desk.localhost:27777" http://127.0.0.1:27777/given)"
that "a tool started this way finds gh" grep -q '"gh":true' <<<"$G"
that "a tool started this way finds floor" grep -q '"floor":true' <<<"$G"

# A command on PATH is a link to the launcher that the app has written.
mkdir "$DIR/bin" && ln -s "$DIR/home/launcher" "$DIR/bin/floor"
command_says() { env MILLRYTE_SAFE_MODE=1 MILLRYTE_HOME="$DIR/home" "$DIR/bin/floor" --version; }
SAYS="$(codesign -dv "$DIR/home/launcher" 2>&1)"
that "the launcher is signed as itself" grep -q "^Identifier=$ID.launcher$" <<<"$SAYS"
that "and is still whole" codesign --verify --strict "$DIR/home/launcher"
that "a command becomes the tool in the app" test "$(command_says)" = "$("$APP/Contents/Helpers/floor" --version)"
that "and says nothing else" test -z "$(command_says 2>&1 >/dev/null)"

SAYS="$(M port-holder 27341)"
that "the helper names who has a port" grep -q "(pid [0-9]*)" <<<"$SAYS"
OLD="$(pid)"; TOOLS="$(tool_pids)"
that "started with the job's name but not by macOS, it only hands over" env XPC_SERVICE_NAME="$ID" "$APP/Contents/MacOS/Millryte"
[[ -n "$OLD" && -n "$TOOLS" ]] || { no "a process to kill"; exit 1; }
# One of them paused: it cannot notice by itself that the app is gone.
kill -STOP "$(head -1 <<<"$TOOLS")"
kill -9 "$OLD"
that "killed, macOS starts it again" soon 15 new_app
that "and the tools come back" soon 25 running
for p in $TOOLS; do that "old tool $p has ended" soon 8 ended "$p"; done

TOOLS="$(tool_pids)"
OLD="$(pid)"
[[ -n "$OLD" && -n "$TOOLS" ]] || { no "a process to stop"; exit 1; }
kill -TERM "$OLD"
that "asked to stop, it ends" soon 12 no_pid
for p in $TOOLS; do that "and tool $p with it" ended "$p"; done
sleep 12 # Longer than the 10 seconds macOS waits between two starts.
that "and macOS leaves it down" no_pid
"$APP/Contents/MacOS/Millryte"
that "opened again, all four tools run" soon 25 running

# macOS asks apps to quit this way at logout. A paused tool takes the full 7 seconds to stop, so an app that is
# gone sooner has not stopped its tools.
TOOLS="$(tool_pids)"; P="$(head -1 <<<"$TOOLS")"
[[ -n "$P" ]] || { no "a tool to pause"; exit 1; }
kill -STOP "$P"
osascript -e "tell application id \"$ID\" to quit" >/dev/null 2>&1 & ASK=$!
sleep 3
that "told to quit, it stays until its tools have ended" eval '[[ -n "$(pid)" ]]'
that "and then ends" soon 12 no_pid
for p in $TOOLS; do that "and tool $p with it" ended "$p" || true; done
if ! ended "$P"; then kill -9 "$P"; fi
wait "$ASK"

# The same when macOS starts it: no tool, no port, and nothing that listens for links.
change "$APP"
launchctl kickstart "$JOB"
# Its own path: the other changed copy has written to the same log.
refused() { grep -q "$APP is not as it was signed" "$DIR/home/logs/app.log"; }
that "changed while it was down, it says why in its log" soon 10 refused
that "and does not run" eval '! M status >/dev/null 2>&1'
# A test copy writes the message down and shows nothing.
messages() { grep -c "^Millryte cannot start.$" "$DIR/home/logs/not-started.log" 2>/dev/null; }
once() { test "$(messages)" = 1; }
that "it has a message for the user" soon 15 once
that "and ends" soon 5 no_pid
sleep 12 # Longer than the 10 seconds macOS waits between two starts.
that "macOS leaves it down" no_pid
that "and there was only one message" once
restore "$APP"
"$APP/Contents/MacOS/Millryte"
that "put right and opened again, all four tools run" soon 25 running
# It cannot write to its folder.
OLD="$(pid)"; [[ -n "$OLD" ]] || { no "a process to stop"; exit 1; }
kill -TERM "$OLD"
that "asked to stop once more, it ends" soon 12 no_pid
chmod 500 "$DIR/home"
launchctl kickstart "$JOB"
could_not() { test "$(grep -c "^Millryte could not start.$" "$DIR/home/logs/not-started.log")" = 1; }
that "it says that it could not start" soon 15 could_not
that "and names its folder" grep -q "cannot write to its folder .*It keeps trying by itself.$" "$DIR/home/logs/not-started.log"
sleep 25 # Two more starts.
that "only once, although macOS starts it again" could_not
chmod 700 "$DIR/home"
that "once it can write, all four tools run by themselves" soon 40 running
if [[ -n "${KEEP_OPEN:-}" ]]; then echo "open for $KEEP_OPEN s: $APP"; sleep "$KEEP_OPEN"; fi
