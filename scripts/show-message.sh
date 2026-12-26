#!/usr/bin/env bash
# Show the update helper's one message on this Mac, once, marked TEST. Nobody else can say whether macOS first asks for a
# permission, so a person has to look.
#
#   scripts/show-message.sh
#
# macOS runs the helper here as a job, as in a real update: signed, with no app, under a name of its own. The job and its
# folders are removed at the end. No app, store, login item or setting is touched. It needs the signing identity (SIGN_ID).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
[[ -t 0 && -t 1 ]] || { echo "show-message: run this in a terminal, with a person in front of the screen" >&2; exit 64; }
ID="test.millryte.message-$$"
JOB="gui/$(id -u)/$ID"
# Only the job's file, and not in TMPDIR: launchd refuses one on a drive that is mounted without owners, as external ones often are.
JOB_DIR="${HOME:?}/millryte-test-job-file.$ID"

# All of it before the question, so that the message comes at once after it.
echo "Building and signing the helper. This can take a minute, and shows nothing yet."
. "$ROOT/scripts/release-lib.sh"
DIR="$(new_folder)"
gone() { ! launchctl print "$JOB" >/dev/null 2>&1; }
finish() {
  gone || launchctl bootout "$JOB" 2>/dev/null || true
  for ((k = 0; k < 50; k++)); do gone && break; sleep 0.2; done
  if [[ "$DIR" == */millryte.?????? ]]; then rm -rf "${DIR:?}"; fi
  rm -f "${JOB_DIR:?}/job.plist"
  if [[ -d "$JOB_DIR" ]]; then rmdir "${JOB_DIR:?}" || true; fi
  if gone && [[ ! -e "$DIR" && ! -e "$JOB_DIR" ]]; then echo "Removed: the job and its folders."; else echo "STILL THERE: $JOB, $DIR or $JOB_DIR"; fi
}
trap finish EXIT

cargo build -q --manifest-path "$ROOT/Cargo.toml" --bin millryte-helper
cp "${CARGO_TARGET_DIR:-$ROOT/target}/debug/millryte-helper" "$DIR/helper"
codesign --force --options runtime --timestamp=none --identifier "$ID" --sign "${SIGN_ID:-Developer ID Application}" "$DIR/helper"
mkdir "$JOB_DIR"
cat > "$JOB_DIR/job.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$ID</string>
  <key>ProgramArguments</key><array><string>$DIR/helper</string><string>show-a-test-message</string></array>
  <key>RunAtLoad</key><true/>
  <key>StandardOutPath</key><string>$DIR/said</string>
  <key>StandardErrorPath</key><string>$DIR/said</string>
</dict></plist>
P
plutil -lint -s "$JOB_DIR/job.plist"

cat <<T
In a moment macOS shows ONE message in the middle of the screen. It is only a test:

    TEST: Millryte could not finish an update

    This is only a test. Nothing is wrong, and there is nothing to do.
    Millryte is not running now, and neither are its tools. Your data is safe.
    Please download Millryte 1.2.0 and put it into Applications. The rest then happens by itself.

Click its button. If you don't, it goes away after two minutes. Your tools go on running as before.

Please watch for one thing: does macOS ask you for a permission, or show a note such as "Background Items Added"?
A question about access to a drive or a folder does not count: it can come from where this test keeps its files ($DIR).

T
read -r -p "Press Return to show it, or Ctrl-C to stop here. " _
launchctl bootstrap "gui/$(id -u)" "$JOB_DIR/job.plist"
for ((k = 0; k < 50; k++)); do [[ -s "$DIR/said" ]] && break; sleep 0.2; done
echo "The helper says: $(cat "$DIR/said" 2>/dev/null || echo nothing)"
# A Return that was pressed while waiting must not count as the answer.
while read -r -t 1 _; do :; done
read -r -p "Press Return once you have clicked the message away. " _
