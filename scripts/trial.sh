#!/bin/bash
# A TEST copy of Millryte for trying the link between two real Macs. It shares nothing with the user's own Millryte: it has its own
# identifier, its own ports, stand-ins for the tools, and one folder, ~/millryte-trial, that holds all of it.
#
#   scripts/trial.sh build <empty folder>   make it, check it and pack it into <folder>/millryte-trial.zip. Starts nothing
#
# On each Mac, unpack that with `ditto -x -k millryte-trial.zip ~`. Millryte's repository is not needed there:
#
#   ~/millryte-trial/trial.sh check         is it whole, and does it name only what is its own? Starts nothing
#   ~/millryte-trial/trial.sh show          VISIBLE: puts it into the menu bar. macOS may say that it added a login item
#   ~/millryte-trial/trial.sh end           stop it, remove it and the folder, and say whether anything is left
#
# `end` takes the logs away as well. It leaves what macOS itself has kept: the answer about the local network, and the firewall's.
# For another trial raise the number in ID, so that macOS takes it for an app that it does not know yet.
set -uo pipefail
ID=test.millryte.trial1
NAME=millryte-trial
PORTS=(28411 28412 28413 28414)
LINK=47342 # What a test copy takes when nothing is set.
TOOLS=(drafting-desk review-desk floor rulebook)
TITLES=("Drafting Desk" "Review Desk" "Floor" "Rulebook")
REAL=au.com.deverge.millryte
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
RULE="anchor apple generic and identifier \"$ID\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"X5QKPRCC72\""

fail() { echo "trial: $*" >&2; exit 1; }
BAD=0
that() { local what="$1"; shift; if "$@"; then echo "ok    $what"; else echo "FAIL  $what"; BAD=1; fi; }
gone() { if [[ -z "$2" ]]; then echo "ok    no $1 is left"; else echo "LEFT  $1: $2"; BAD=1; fi; }

table() {
  local i
  echo "{ \"identifier\": \"$ID\", \"home\": \"~/$NAME/home\", \"tools\": ["
  for i in 0 1 2 3; do
    ((i == 0)) || echo ,
    printf '  { "name": "%s", "title": "%s", "port": %s, "program": "Helpers/%s",\n' "${TOOLS[i]}" "${TITLES[i]}" "${PORTS[i]}" "${TOOLS[i]}"
    printf '    "store": { "variable": "STAND_IN_DB", "path": "~/%s/data/%s.db" },\n' "$NAME" "${TOOLS[i]}"
    printf '    "env": { "STAND_IN_APP": "%s", "STAND_IN_DEFAULT_DB": "~/%s/data/%s.db" } }' "$ID" "$NAME" "${TOOLS[i]}"
  done
  echo " ] }"
}

# Says what is allowed and refuses the rest: a list of what is forbidden could be out of date.
own_table() { # <millryte.json>
  local i t is
  t() { plutil -extract "$1" raw "$2" 2>/dev/null; }
  [[ "$(t identifier "$1")" == "$ID" && "$(t home "$1")" == "~/$NAME/home" && "$(t tools "$1")" == 4 ]] || return 1
  for i in 0 1 2 3; do
    t="${TOOLS[i]}"
    is="$(t "tools.$i.name" "$1") $(t "tools.$i.port" "$1") $(t "tools.$i.program" "$1") $(t "tools.$i.store.path" "$1")"
    [[ "$is" == "$t ${PORTS[i]} Helpers/$t ~/$NAME/data/$t.db" ]] || return 1
    [[ "$(t "tools.$i.env.STAND_IN_DEFAULT_DB" "$1")" == "~/$NAME/data/$t.db" ]] || return 1
  done
}

# The app reads the table that it was built with, so that is the one that has to be checked.
built_in() { # <program> <millryte.json>
  /usr/bin/perl -e 'local $/; open A, "<", $ARGV[0] or exit 1; open B, "<", $ARGV[1] or exit 1; $a = <A>; $b = <B>;
    exit(length($b) > 100 && index($a, $b) >= 0 ? 0 : 1)' "$1" "$2"
}
signed() { codesign --verify --deep --strict "$1" 2>/dev/null; }
ours() { codesign --verify -R="$RULE" "$1" 2>/dev/null; }
# Without a pipe: with `grep -q` behind one, a hit can end `xattr` early, and pipefail then takes the hit for none.
no_mark() { local all; all="$(xattr -r "$1" 2>/dev/null)" || return 1; [[ "$all" != *com.apple.quarantine* ]]; }

whole() { # <folder>
  local app="$1/Millryte.app" r
  r="$app/Contents/Resources/millryte.json"
  that "the table names only this trial's own folder, ports and programs" own_table "$r"
  that "the app has the same table built in" built_in "$app/Contents/MacOS/Millryte" "$r"
  that "the command has it, too" built_in "$app/Contents/Helpers/millryte" "$r"
  that "the signature is whole, for everything inside" signed "$app"
  that "it is signed by Deverge, for this trial" ours "$app"
  that "it has no mark of a download" no_mark "$1"
}

build() { # <empty folder>
  local root out pack
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 1
  [[ -f "$root/scripts/bundle-mac.sh" ]] || fail "build needs Millryte's repository"
  [[ -d "${1:-}" && -z "$(ls -A "$1")" ]] || fail "build needs a folder that is empty"
  out="$(cd "$1" && pwd -P)" && pack="$out/$NAME"
  mkdir -p "$pack/data" "$out/tools" && chmod 700 "$pack" "$pack/data" || exit 1
  table > "$out/table.json"
  cargo build -q --release --manifest-path "$root/Cargo.toml" --bin stand-in || fail "the stand-in cannot be built"
  local t; for t in "${TOOLS[@]}"; do cp "${CARGO_TARGET_DIR:-$root/target}/release/stand-in" "$out/tools/$t" || exit 1; done
  # A release build has no hooks for tests in it.
  PROFILE=release "$root/scripts/bundle-mac.sh" --test "$ID" "$out/table.json" "$out/tools" "$pack" || fail "the app cannot be built"
  cp "$root/scripts/trial.sh" "$pack/trial.sh" && chmod 755 "$pack/trial.sh" || exit 1
  echo "$ID" > "$pack/trial"
  whole "$pack"
  # And once more as the other Mac gets it.
  (cd "$out" && ditto -c -k --sequesterRsrc --keepParent "$NAME" "$NAME.zip") && mkdir "$out/unpacked" \
    && ditto -x -k "$out/$NAME.zip" "$out/unpacked" || fail "it cannot be packed"
  echo "unpacked again:"
  whole "$out/unpacked/$NAME"
  that "and nothing in it has changed" diff -r "$pack" "$out/unpacked/$NAME"
  [[ $BAD == 0 ]] || fail "do not use it"
  echo "ready: $out/$NAME.zip"
}

DIR="$HOME/$NAME"
APP="$DIR/Millryte.app"
JOB="gui/$(id -u)/$ID"

# Only a folder that this script made: one and not a link to one, this user's, and with this trial's mark in it.
is_ours() { [[ -n "$HOME" && -d "$DIR" && ! -L "$DIR" && -O "$DIR" && "$(cat "$DIR/trial" 2>/dev/null)" == "$ID" ]]; }

# By the program's whole path, as macOS gives it, and not by its name or by words in its command line. For the app that macOS has started
# `ps` gives no folder, so there its file is asked for.
mine() {
  local at; at="$(cd "$DIR" 2>/dev/null && pwd -P)" || return 0
  ps -U "$(id -u)" -xo pid=,comm= | while read -r pid comm; do
    case "$comm" in
      "$DIR"/*|"$at"/*) echo "$pid" ;;
      /*) ;;
      *Millryte|Contents/*) [[ "$(lsof -w -a -p "$pid" -d txt -Fn 2>/dev/null)" != *"n$at/Millryte.app/Contents/MacOS/Millryte"* ]] || echo "$pid" ;;
    esac
  done
}
job() { launchctl print "$JOB" 2>/dev/null | head -1; }
# UDP as well: the link.
listening() {
  local p; for p in "${PORTS[@]}"; do lsof -nP -iTCP:"$p" -sTCP:LISTEN -t 2>/dev/null; done
  lsof -nP -iTCP:$LINK -sTCP:LISTEN -t 2>/dev/null; lsof -nP -iUDP:$LINK -t 2>/dev/null
}
soon() { local until=$((SECONDS + $1)); shift; while ! "$@"; do ((SECONDS < until)) || return 1; sleep 0.2; done; }
none() { [[ -z "$(mine)" ]]; }
no_job() { [[ -z "$(job)" ]]; }

facts() {
  echo "      macOS $(sw_vers -productVersion), $(uname -m)"
  if launchctl print "gui/$(id -u)/$REAL" 2>/dev/null | grep "state = running" > /dev/null; then
    echo "      the installed Millryte runs"
  else
    echo "      the installed Millryte does not run"
  fi
}

runs() { "$APP/Contents/Helpers/millryte" status 2>/dev/null | grep "TEST COPY" > /dev/null; }
show() {
  is_ours || fail "$DIR is not there, or not this trial's"
  facts; whole "$DIR"
  if no_job; then that "nobody uses its ports" test -z "$(listening)"; fi
  [[ $BAD == 0 ]] || fail "not started"
  "$APP/Contents/MacOS/Millryte" || fail "macOS did not start it"
  that "it runs, and says that it is a test copy" soon 25 runs
  exit $BAD
}

end() {
  local pid
  is_ours || fail "$DIR is not there, or not this trial's, so nothing was touched"
  # Each step on its own, because the trial can have stopped anywhere.
  if [[ -x "$APP/Contents/MacOS/Millryte" ]]; then "$APP/Contents/MacOS/Millryte" --unregister; fi
  soon 20 no_job || launchctl bootout "$JOB" 2>/dev/null
  soon 5 none || for pid in $(mine); do kill "$pid" 2>/dev/null; done
  soon 10 none || for pid in $(mine); do kill -9 "$pid" 2>/dev/null; done
  if ! soon 5 none; then fail "these still run, so the folder stays: $(mine | xargs)"; fi
  "$LSREGISTER" -u "$APP" 2>/dev/null
  rm -rf -- "${HOME:?}/${NAME:?}"
  gone job "$(job)"
  gone "folder" "$(ls -d "$DIR" 2>/dev/null)"
  gone "port in use" "$(listening | sort -u | xargs)"
  gone "file in the Library" "$(ls -d "$HOME"/Library/{LaunchAgents,Preferences,Caches,HTTPStorages,WebKit,Containers,"Saved Application State","Application Support"}/"$ID"* 2>/dev/null)"
  facts
  exit $BAD
}

# The whole script is read before anything runs, because `end` removes it.
main() {
  case "${1:-}" in
    build) build "${2:-}" ;;
    check) is_ours || fail "$DIR is not there, or not this trial's"; facts; whole "$DIR"; exit $BAD ;;
    show) show ;;
    end) end ;;
    *) sed -n '2,15p' "${BASH_SOURCE[0]}"; exit 64 ;;
  esac
  exit
}
main "$@"
