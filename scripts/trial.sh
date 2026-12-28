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
PATIENCE=20 # Seconds for one answer of macOS or of the app.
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
# Ends a command that takes longer, and gives 124 then.
within() { # <seconds> <command...>
  local until=$((SECONDS + $1)) pid; shift
  "$@" & pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    if ((SECONDS >= until)); then kill -9 "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; return 124; fi
    sleep 0.1
  done
  wait "$pid" 2>/dev/null
}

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

# Each of these three looks once and puts what it finds into FOUND. **Whoever could not look does not say that nothing is there**: then the
# script ends, before anything more is stopped or deleted. So call them as they are, and not in `$(...)`.
FOUND=""
could_not() { # <command> <code> <what it said>
  local how="it failed with $2"; [[ "$2" != 124 ]] || how="it gave no answer in $PATIENCE seconds"
  fail "\`$1\` could not say what is still there ($how${3:+: $3}). Nothing more was stopped or deleted. Log in on this Mac as usual, and run this again in Terminal. If it says the same again, restart the Mac and run it once more"
}

look_job() {
  local said code
  said="$(within $PATIENCE launchctl print "$JOB" 2>&1)"; code=$?
  FOUND=""
  if [[ $code == 0 ]]; then FOUND="$JOB"
  elif [[ $code != 113 || "$said" != *"Could not find service"* ]]; then could_not launchctl $code "${said//$'\n'/ }"; fi
}

# `lsof` ends with 1 also when there is nothing to list. So each question asks for this script as well, and that has to be in the answer.
ask_lsof() { # <the line that has to be there> <arguments...>
  local must="$1" code; shift
  FOUND="$(within $PATIENCE lsof -w "$@" 2>/dev/null)"; code=$?
  [[ $'\n'"$FOUND"$'\n' == *$'\n'"$must"$'\n'* ]] || could_not lsof $code ""
}

# The trial's programs: by the whole path of the file, and not by a name or by words in the command line. `ps` gives no folder for the app
# that macOS has started, and for such ones `lsof` is asked which file they run.
look_mine() {
  local at all code pid state comm me="" ask=$$ found="" line
  at="$(cd "$DIR" && pwd -P)" || fail "$DIR cannot be opened"
  all="$(within $PATIENCE ps -ww -U "$(id -u)" -xo pid=,state=,comm=)"; code=$?
  while read -r pid state comm; do
    [[ "$pid" != $$ ]] || me=1
    # It has ended, and has no file any more.
    [[ -n "$pid" && "$state" != Z* && "${state#?}" != *E* ]] || continue
    case "$comm" in
      "$DIR"/*|"$at"/*) found="$found $pid" ;;
      /*) ;;
      *) ask="$ask,$pid" ;;
    esac
  done <<< "$all"
  [[ $code == 0 && -n "$me" ]] || could_not ps $code ""
  ask_lsof "p$$" -a -p "$ask" -d txt -Fpn
  pid=""
  while read -r line; do
    case "$line" in
      p*) pid="${line#p}" ;;
      # The first one is the program, and the others are what it has loaded.
      n*) case "$line" in "n$DIR"/*|"n$at"/*) [[ -z "$pid" ]] || found="$found $pid" ;; esac; pid="" ;;
    esac
  done <<< "$FOUND"
  FOUND="${found# }"
}

# UDP as well: the link.
look_ports() {
  local all; all="$(IFS=,; echo "${PORTS[*]},$LINK")"
  ask_lsof $$ -nP -t -p $$ -iTCP:"$all" -sTCP:LISTEN; all="$FOUND"
  ask_lsof $$ -nP -t -p $$ -iUDP:"$LINK"
  FOUND="$(printf '%s\n' "$all" "$FOUND" | sort -u | grep -vx $$ | xargs)"
}
soon() { local until=$((SECONDS + $1)); shift; while ! "$@"; do ((SECONDS < until)) || return 1; sleep 0.2; done; }
none() { look_mine; [[ -z "$FOUND" ]]; }
no_job() { look_job; [[ -z "$FOUND" ]]; }

facts() {
  local said code
  echo "      macOS $(sw_vers -productVersion), $(uname -m)"
  said="$(within $PATIENCE launchctl print "gui/$(id -u)/$REAL" 2>&1)"; code=$?
  if [[ $code == 0 && "$said" == *"state = running"* ]]; then echo "      the installed Millryte runs"
  elif [[ $code == 0 || $code == 113 ]]; then echo "      the installed Millryte does not run"
  else echo "      launchctl could not say whether the installed Millryte runs"; fi
}

runs() { [[ "$(within 10 "$APP/Contents/Helpers/millryte" status 2>/dev/null)" == *"TEST COPY"* ]]; }
show() {
  is_ours || fail "$DIR is not there, or not this trial's"
  facts; whole "$DIR"
  if no_job; then look_ports; that "nobody uses its ports" test -z "$FOUND"; fi
  [[ $BAD == 0 ]] || fail "not started"
  within 60 "$APP/Contents/MacOS/Millryte" || fail "macOS did not start it. Run \`end\` before you try again"
  that "it runs, and says that it is a test copy" soon 25 runs
  exit $BAD
}

# What macOS keeps for an app, by its identifier.
traces() {
  local d f
  for d in "$HOME"/Library/{LaunchAgents,Preferences,Caches,HTTPStorages,WebKit,Containers,"Saved Application State","Application Support"} \
    "$CACHES" "$TEMP"; do
    [[ -d "$d" ]] || continue
    ls "$d" > /dev/null 2>&1 || { echo "$d cannot be read"; continue; }
    for f in "$d/$ID"*; do [[ ! -e "$f" && ! -L "$f" ]] || echo "$f"; done
  done
}

end() {
  local pid code
  is_ours || fail "$DIR is not there, or not this trial's, so nothing was touched"
  CACHES="$(getconf DARWIN_USER_CACHE_DIR)" && TEMP="$(getconf DARWIN_USER_TEMP_DIR)" && [[ "$CACHES" == /*/ && "$TEMP" == /*/ ]] \
    || fail "macOS does not say where its temporary files are, so nothing was touched"
  # Before anything is touched: can all of it be seen?
  look_job; look_mine; look_ports
  # Each step on its own, because the trial can have stopped anywhere.
  if [[ -x "$APP/Contents/MacOS/Millryte" ]]; then
    within $PATIENCE "$APP/Contents/MacOS/Millryte" --unregister; code=$?
    if [[ $code == 124 ]]; then echo "      the app gave no answer in $PATIENCE seconds, so its login item is removed without it"
    elif [[ $code != 0 ]]; then echo "      the app could not remove its login item, so that is done without it"; fi
    [[ $code != 0 ]] || soon 20 no_job
  fi
  if ! no_job; then
    within $PATIENCE launchctl bootout "$JOB" 2>/dev/null
    soon 10 no_job || fail "macOS still has its login item ($JOB), so the folder stays. Run this again"
  fi
  soon 5 none || for pid in $FOUND; do kill "$pid" 2>/dev/null; done
  soon 10 none || for pid in $FOUND; do kill -9 "$pid" 2>/dev/null; done
  soon 5 none || fail "these still run, so the folder stays: $FOUND"
  within $PATIENCE "$LSREGISTER" -u "$APP" > /dev/null 2>&1
  # The mark and this script go last. If anything cannot be deleted, `end` can then be run again.
  if find "${HOME:?}/${NAME:?}" -mindepth 1 -maxdepth 1 ! -name trial ! -name trial.sh -exec rm -rf -- {} + \
    && [[ -z "$(ls -A "$DIR" | grep -vx -e trial -e trial.sh)" ]]; then rm -rf -- "${HOME:?}/${NAME:?}"; fi
  rm -rf -- "${CACHES:?}${ID:?}" "${TEMP:?}${ID:?}.not-started"
  look_job; gone job "$FOUND"
  gone "folder" "$(ls -d "$DIR" 2>/dev/null)"
  look_ports; gone "port in use" "$FOUND"
  gone "file of it in the Library or among the temporary files" "$(traces)"
  facts
  [[ $BAD == 0 ]] || echo "Not everything is gone. Run this again, or say what is LEFT."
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
