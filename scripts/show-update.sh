#!/usr/bin/env bash
# Show the updates in the real menu, on a TEST copy with releases of its own. Nothing of the user's own Millryte is touched.
#
#   scripts/show-update.sh build    make three versions and check them. Shows nothing
#   scripts/show-update.sh show     VISIBLE: puts the TEST copy into the menu bar. Version 1.1.0 is there as a release
#   scripts/show-update.sh next     1.2.0 is there too, which does not work
#   scripts/show-update.sh click [tool]   as a click on the version that waits, and yes to the question about this tool
#   scripts/show-update.sh end      take everything away again
#
# 1.0.0  Floor does not work. The others do.
# 1.1.0  Floor still does not work, and its data would change: Millryte asks first. Afterwards: "Not checked: Floor".
# 1.2.0  Floor works again, so nothing is asked. Rulebook works on the copy and crashes after the exchange, so 1.1.0 comes back, and what 1.2.0 left is kept.
#
# After each update there is a notification that begins with "TEST". Before the first one, macOS asks whether that is allowed. The
# answer stays in System Settings, Notifications, also after "end".
#
# The tools are stand-ins. The identifier, the ports and the folder are the test's own. It needs the signing identity.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ID=test.millryte.sitting
# Not in TMPDIR, as everywhere else: macOS lets no app in /tmp send a notification, and does not ask the user either. "end" removes it.
DIR="$HOME/millryte-sitting"
APP="$DIR/Applications/Millryte.app"
PORT=28300
JOB="gui/$(id -u)/$ID"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
fail() { echo "show-update: $*" >&2; exit 1; }

# Programs of this test: those that were started from its folder, and its server.
mine() { ps -axo pid=,command= | awk -v d="$DIR/" 'index($0, d) && ($2 ~ "^" d || index($0, d "server.py"))' | grep -v awk || true; }
jobs_left() { launchctl list | awk '{ print $3 }' | grep "^$ID" || true; }

table() { # <words for floor> <words for rulebook>
  tool() {
    printf '{ "name": "%s", "title": "%s", "port": %s, "program": "Helpers/%s",\n' "$1" "$2" "$3" "$1"
    printf '  "store": { "variable": "STAND_IN_DB", "path": "%s/%s.db" },\n' "$DIR/data" "$1"
    printf '  "env": { "STAND_IN_APP": "%s", "STAND_IN_DB": "%s/%s.db", "STAND_IN": "%s" } }' "$ID" "$DIR/data" "$1" "$4"
  }
  echo "{ \"identifier\": \"$ID\", \"home\": \"$DIR/home\", \"tools\": ["
  tool drafting-desk "Drafting Desk" $((PORT + 1)) store=1; echo ,
  tool review-desk "Review Desk" $((PORT + 2)) store=1; echo ,
  tool floor Floor $((PORT + 3)) "$1"; echo ,
  tool rulebook Rulebook $((PORT + 4)) "$2"; echo "] }"
}

version() { # <version> <words for floor> <words for rulebook> <folder of its tools>
  local out="$DIR/$1" app="$DIR/$1/Millryte.app"
  mkdir "$out"
  table "$2" "$3" > "$out/table.json"
  "$ROOT/scripts/bundle-mac.sh" --test "$ID" "$out/table.json" "$DIR/$4" "$out" > "$out/said" 2>&1 \
    || { cat "$out/said"; fail "no bundle of $1"; }
  echo "$1" > "$app/Contents/Resources/test-version"
  echo "http://127.0.0.1:$PORT" > "$app/Contents/Resources/test-github"
  # Its notifications are real ones, so macOS asks for permission after the first update.
  touch "$app/Contents/Resources/test-notify"
  plutil -replace CFBundleShortVersionString -string "$1" "$app/Contents/Info.plist"
  codesign --force --options runtime --timestamp=none --sign "${SIGN_ID:-Developer ID Application}" "$app" 2>/dev/null
  # As a release, and as the app unpacks it.
  local zip="Millryte-v$1-macos.zip"
  (cd "$out" && ditto -c -k --sequesterRsrc --keepParent Millryte.app "$DIR/releases/$zip")
  (cd "$DIR/releases" && shasum -a 256 "$zip" > "$zip.sha256")
  mkdir "$out/unpacked" && tar -xf "$DIR/releases/$zip" -C "$out/unpacked"
  codesign --verify --deep --strict -R="$RULE" "$out/unpacked/Millryte.app" || fail "$1 is not whole after unpacking"
  echo "ok    $1 is signed by Deverge, also after it was zipped and unpacked"
}
RULE="anchor apple generic and identifier \"$ID\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"X5QKPRCC72\""

case "${1:-}" in
  build)
    [[ ! -e "$DIR" ]] || fail "$DIR is there already: run \"end\" first"
    mkdir -p "$DIR/tools" "$DIR/tools-new" "$DIR/releases" "$DIR/data" "$DIR/Applications"
    # The notification names Drafting Desk, which is 0.13.0 in the newer versions.
    STAND_IN_VERSION=0.13.0 cargo build -q --manifest-path "$ROOT/Cargo.toml" --bin stand-in
    cp "$ROOT/target/debug/stand-in" "$DIR/tools-new/drafting-desk"
    STAND_IN_VERSION=0.12.0 cargo build -q --manifest-path "$ROOT/Cargo.toml" --bin stand-in
    for t in drafting-desk review-desk floor rulebook; do cp "$ROOT/target/debug/stand-in" "$DIR/tools/$t"; done
    for t in review-desk floor rulebook; do cp "$DIR/tools/$t" "$DIR/tools-new/$t"; done
    # Floor has data from when it still worked.
    sqlite3 "$DIR/data/floor.db" "PRAGMA journal_mode=WAL; CREATE TABLE notes(text TEXT); INSERT INTO notes VALUES ('a post'); PRAGMA user_version=1;" >/dev/null
    version 1.0.0 store=1,exit=78 store=1 tools
    version 1.1.0 store=2,exit=78 store=1 tools-new
    version 1.2.0 store=2 store=2,outside,crash=300 tools-new
    ditto "$DIR/1.0.0/Millryte.app" "$APP"
    cat > "$DIR/server.py" <<'P'
import http.server, os, sys
where, port = sys.argv[1], int(sys.argv[2])
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        page = f"http://127.0.0.1:{port}/o/r/releases"
        if self.path == "/o/r/releases/latest":
            self.send_response(302)
            self.send_header("Location", page + "/tag/v" + open(where + "/latest").read().strip())
            self.send_header("Content-Length", "0"); self.end_headers(); return
        file = where + "/releases/" + os.path.basename(self.path)
        if not self.path.startswith("/o/r/releases/download/") or not os.path.isfile(file):
            self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers(); return
        data = open(file, "rb").read()
        self.send_response(200); self.send_header("Content-Length", str(len(data))); self.end_headers()
        self.wfile.write(data)
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("127.0.0.1", port), Page).serve_forever()
P
    echo "ready: $DIR" ;;
  show)
    [[ -x "$APP/Contents/MacOS/Millryte" ]] || fail "run \"build\" first"
    echo 1.1.0 > "$DIR/latest"
    nohup python3 -I "$DIR/server.py" "$DIR" "$PORT" > "$DIR/server.log" 2>&1 &
    echo $! > "$DIR/server.pid"
    "$APP/Contents/MacOS/Millryte" ;;
  click)
    printf '%s\n' "${@:2}" | sed '/^$/d' > "$DIR/home/test-click.new"
    mv "$DIR/home/test-click.new" "$DIR/home/test-click" ;;
  next) echo 1.2.0 > "$DIR/latest" ;;
  end)
    # Each step on its own, because `show` can have stopped anywhere.
    launchctl bootout "$JOB.helper" 2>/dev/null || true
    rm -f "$HOME/Library/LaunchAgents/$ID.helper.plist"
    # Also when no job runs: macOS can still have the app in its list.
    if [[ -x "$APP/Contents/MacOS/Millryte" ]]; then "$APP/Contents/MacOS/Millryte" --unregister || true; fi
    for ((n = 0; n < 100; n++)); do [[ -n "$(jobs_left)$(mine | grep -v server.py)" ]] || break; sleep 0.2; done
    if launchctl print "$JOB" >/dev/null 2>&1; then launchctl bootout "$JOB" || true; fi
    # Whatever still runs from the test's own folder, by its id. The server is one of them.
    mine | while read -r pid _; do kill "$pid" 2>/dev/null || true; done
    for ((n = 0; n < 50; n++)); do [[ -n "$(mine)" ]] || break; sleep 0.2; done
    mine | while read -r pid _; do kill -9 "$pid" 2>/dev/null || true; done
    for a in "$APP" "$DIR"/{1.0.0,1.1.0,1.2.0}/{,unpacked/}Millryte.app "$DIR/home/update/Millryte.app"; do
      "$LSREGISTER" -u "$a" 2>/dev/null || true
    done
    rm -rf "$HOME/millryte-sitting"
    BAD=0
    gone() { if [[ -z "$2" ]]; then echo "ok    no $1 is left"; else echo "LEFT  $1: $2"; BAD=1; fi; }
    gone "job" "$(jobs_left)"
    gone "process" "$(mine)"
    gone "port" "$(lsof -nP -iTCP:$PORT-$((PORT + 4)) -sTCP:LISTEN 2>/dev/null || true)"
    gone "folder" "$(ls -d "$DIR" 2>/dev/null || true)"
    gone "file of a job" "$(ls "$HOME/Library/LaunchAgents" 2>/dev/null | grep "^\.*$ID" || true)"
    exit $BAD ;;
  *) sed -n '2,9p' "$0"; exit 64 ;;
esac
