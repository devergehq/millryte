#!/bin/bash
# A TEST copy of Millryte for trying the link between two real Macs. It shares nothing with the user's own Millryte: it has its own
# identifier, its own ports and records, and one folder in /Users/Shared that holds all of it and that only this user can open.
#
#   scripts/trial.sh build <empty folder>          with the real tools: make it, check it and pack it. Starts no app
#   scripts/trial.sh build --asks <empty folder>   a second, small one with stand-ins: only for macOS's question about the local network
#
# On each Mac, unpack that with `ditto -x -k <name>.zip /Users/Shared`. **The folder must not be there before**: ditto would put the new
# files among the old ones. `check` and `show` refuse that. Millryte's repository is not needed there. `trial.sh` is then in
# the folder of the trial:
#
#   trial.sh check             is it whole, does it name only what is its own, and is each tool kept in? Starts no app
#   trial.sh show              VISIBLE: puts it into the menu bar. macOS may say that it added a login item
#   trial.sh records <word>    makes one made-up record in each of the four tools, with this word in it
#   trial.sh run <command...>  runs a command of this trial, such as `floor search <word>` or `millryte status`
#   trial.sh watch             writes what the menu says to watch.log, with the time, whenever it changes. Until `end`
#   trial.sh allele            a stand-in for Allele with one session, `trial`. It types nothing and writes down what it was given. Until `end`
#   trial.sh notice <word>     on the Mac with the records: gives a notice for that session to the other Mac, twice with the same id
#   trial.sh typed <word>      on the other Mac: whether its stand-in was given that notice exactly once
#   trial.sh end               stop it, remove it and the folder, and say whether anything is left
#
# **This copy cannot ask the user's Allele**: it asks only the stand-in in its own folder, and the app itself decides that. `check` asks it.
# **The real tools cannot get at the user's own records.** scripts/trial-tool.c is linked into each and shuts it in
# before its first line, also when somebody starts the file by hand.
#
# `end` takes the logs away as well. It leaves what macOS itself has kept: the answer about the local network, and the firewall's.
# For another trial raise the number in ID and NAME, so that macOS takes it for an app that it does not know yet.
set -uo pipefail
ID=test.millryte.trial2
NAME=millryte-trial2
PORTS=(28421 28422 28423 28424)
LINK=47342 # What a test copy takes when nothing is set.
PLACE=/Users/Shared # The same path on every Mac, whatever its user is called. The table and the tools have it built in.
PATIENCE=20 # Seconds for one answer of macOS or of the app.
TOOLS=(drafting-desk review-desk floor rulebook)
# The app and its command get none of this terminal's settings: MILLRYTE_HOME would lead them to another Millryte.
CLEAN=(env -i HOME="${HOME:-}" PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8)
# For a question to a tool of which it is not known yet whether it shuts itself in: a home folder that is empty and stays so.
NOWHERE=(env -i HOME=/var/empty PATH=/usr/bin:/bin LANG=en_US.UTF-8)
TITLES=("Drafting Desk" "Review Desk" "Floor" "Rulebook")
STORES=(.drafting-desk/desk.db .review-desk/review-desk.db .floor/floor.db .rulebook/rulebook.db)
VARIABLES=(DRAFTING_DESK_DB REVIEW_DESK_DB FLOOR_DB RULEBOOK_DB)
# The real tools of this trial, from their shared branches.
COMMITS=(b13b01f7aad64f0ebdc11822fbda9a906c7890fb a294a736c894853bb097dd734f6d4cc39a51197d
  00238937262b63daf51dc88a94c96f856adb54b4 577fd226d8a463176b63ecb3cc374193228dd0a7)
PACKAGES=(drafting-desk-cli review-desk floor rulebook)
BRANCHES=(several-macs several-macs several-macs work/several-macs)
REAL=au.com.deverge.millryte
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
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
  echo "{ \"identifier\": \"$ID\", \"home\": \"$PLACE/$NAME/.millryte\", \"tools\": ["
  for i in 0 1 2 3; do
    ((i == 0)) || echo ,
    printf '  { "name": "%s", "title": "%s", "port": %s, "program": "Helpers/%s",\n' "${TOOLS[i]}" "${TITLES[i]}" "${PORTS[i]}" "${TOOLS[i]}"
    # A folder for each: a Mac that joins another one sets whole folders aside.
    printf '    "store": { "variable": "%s", "path": "%s/%s/%s" } }' "${VARIABLES[i]}" "$PLACE" "$NAME" "${STORES[i]}"
  done
  echo " ] }"
}

# Says what is allowed and refuses the rest: a list of what is forbidden could be out of date.
own_table() { # <millryte.json>
  local i t is
  t() { plutil -extract "$1" raw "$2" 2>/dev/null; }
  [[ "$(t identifier "$1")" == "$ID" && "$(t home "$1")" == "$PLACE/$NAME/.millryte" && "$(t tools "$1")" == 4 ]] || return 1
  for i in 0 1 2 3; do
    t="${TOOLS[i]}"
    is="$(t "tools.$i.name" "$1") $(t "tools.$i.port" "$1") $(t "tools.$i.program" "$1") $(t "tools.$i.store.path" "$1")"
    [[ "$is" == "$t ${PORTS[i]} Helpers/$t $PLACE/$NAME/${STORES[i]}" ]] || return 1
    ! t "tools.$i.env" "$1" > /dev/null || return 1
  done
}

# The app reads the table that it was built with, so that is the one that has to be checked.
built_in() { # <program> <millryte.json>
  /usr/bin/perl -e 'local $/; open A, "<", $ARGV[0] or exit 1; open B, "<", $ARGV[1] or exit 1; $a = <A>; $b = <B>;
    exit(length($b) > 100 && index($a, $b) >= 0 ? 0 : 1)' "$1" "$2"
}
signed() { codesign --verify --deep --strict "$1" 2>/dev/null; }
ours() {
  codesign --verify -R="anchor apple generic and identifier \"$ID\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"X5QKPRCC72\"" "$1" 2>/dev/null
}
# Without a pipe: with `grep -q` behind one, a hit can end `xattr` early, and pipefail then takes the hit for none.
no_mark() { local all; all="$(xattr -r "$1" 2>/dev/null)" || return 1; [[ "$all" != *com.apple.quarantine* ]]; }

whole() { # <folder>
  local app="$1/Millryte.app" r t
  r="$app/Contents/Resources/millryte.json"
  that "the table names only this trial's own folder, ports and programs" own_table "$r"
  that "the app has the same table built in" built_in "$app/Contents/MacOS/Millryte" "$r"
  that "the command has it, too" built_in "$app/Contents/Helpers/millryte" "$r"
  that "the signature is whole, for everything inside" signed "$app"
  that "it is signed by Deverge, for this trial" ours "$app"
  that "it has no mark of a download" no_mark "$1"
  for t in "${TOOLS[@]}"; do that "$t shuts itself in" walled "$app/Contents/Helpers/$t"; done
}

# Wherever it lies: while the trial's own folder is not there yet, it refuses to start. A tool without the wall does not know the question.
walled() { # <program>
  local said; said="$(within $PATIENCE "${NOWHERE[@]}" "$1" --kept-in 2>&1)"
  [[ "$said" == "${1##*/} is kept in $PLACE/$NAME" || "$said" == "${1##*/}: this is a trial, and its folder is not there. It was not started." ]]
}
# Each tool says so itself, after it has tried to get out: see scripts/trial-tool.c.
kept_in() { # <tool>
  [[ "$(within $PATIENCE "${NOWHERE[@]}" "$APP/Contents/Helpers/$1" --kept-in 2>&1)" == "$1 is kept in $DIR" ]]
}
# The app says itself where it would look for Allele.
asks_its_own() { [[ "$(within $PATIENCE "${CLEAN[@]}" "$APP/Contents/Helpers/millryte" allele-socket 2>/dev/null)" == "$DIR/.millryte/stand-in-allele.sock" ]]; }
only_mine() { [[ "$(stat -f '%u %Lp' "$DIR")" == "$(id -u) 700" ]]; }
# Until the first `show`, nothing may be in the folder but what was unpacked. `shown` names the build that was shown.
unmixed() {
  [[ -s "$DIR/build" ]] || return 1
  if [[ -e "$DIR/shown" ]]; then cmp -s "$DIR/build" "$DIR/shown"; return; fi
  [[ "$(cd "$DIR" && find . -mindepth 1 -maxdepth 1 ! -name .DS_Store | LC_ALL=C sort | xargs)" == "./Millryte.app ./build ./tmp ./trial ./trial.sh" ]]
}
ready() {
  local t
  whole "$DIR"
  that "it was unpacked into a folder of its own, with nothing old in it" unmixed
  that "only this user can open its folder" only_mine
  that "it asks only its own stand-in, and never this user's Allele" asks_its_own
  for t in "${TOOLS[@]}"; do that "$t can reach nothing outside of it" kept_in "$t"; done
}

# A tool asks one app for a sign-in and believes only that one, and both are built into it: its service, and who has to have signed it. In
# this trial that is the trial's app, still signed by Deverge. So a tool of the trial differs from its commit in these two lines.
asks_this_one() { # <tool> <its folder>
  local file; file="$(git -C "$2" ls-files -- '*src/link.rs')"
  [[ -n "$file" && "$file" != *$'\n'* ]] || fail "$1 does not have one link.rs"
  OLD="$REAL" NEW="$ID" /usr/bin/perl -0777 -i -pe '
    $service = s/"\Q$ENV{OLD}\E\.links"/"$ENV{NEW}.links"/g; $app = s/identifier \\"\Q$ENV{OLD}\E\\"/identifier \\"$ENV{NEW}\\"/g;
    END { $? = $service == 1 && $app == 1 ? 0 : 1 }' "$2/$file" || fail "$1 does not name Millryte's service and its app once each in $file"
  [[ "$(git -C "$2" diff --no-ext-diff --numstat)" == $'2\t2\t'"$file" ]] || fail "$1 differs from its commit in more than two lines"
  # asks_no_other cannot see every such place: the linker keeps equal texts only once.
  ! git -C "$2" grep -qF "$REAL.links" || fail "$1 names Millryte's service in another place, too"
}
# What keeps the tool in names the real service as well, to forbid it. Nothing else in the program may.
asks_no_other() { # <program> <what keeps it in>
  OLD="$REAL" NEW="$ID" /usr/bin/perl -e 'sub of { local $/; open my $f, "<:raw", $_[0] or exit 1; <$f> } $tool = of($ARGV[0]); $wall = of($ARGV[1]);
    sub how_often { my ($in, $what) = @_; my $n = () = $in =~ /\Q$what\E/g; $n }
    $real = "$ENV{OLD}.links"; $its = how_often($wall, $real);
    exit($its > 0 && how_often($tool, $real) == $its && how_often($tool, "identifier \"$ENV{OLD}\"") == 0
      && how_often($tool, "$ENV{NEW}.links") > 0 && how_often($tool, "identifier \"$ENV{NEW}\"") > 0 ? 0 : 1)' "$1" "$2"
}

# The Node and the pnpm that the list of a release has for the pages of this tool. Nothing if it has none.
web_of() { # <tool> <node or pnpm>
  local i
  for i in 0 1 2 3; do
    [[ "$(field "$ROOT/resources/tools.json" "tools.$i.name")" != "$1" ]] || field "$ROOT/resources/tools.json" "tools.$i.web.$2"
  done
}

# The commits are on shared branches and not on the main ones, so scripts/build-tools.sh does not take them.
real_tools() { # <where to put them> <what keeps them in>
  local i t rust src node made
  WORK="$(new_folder)" || return 1
  trap 'rm -rf -- "${WORK:?}"' EXIT
  no_settings_above "$WORK"
  rust="$(rust_folder "$(rust_version "$ROOT")")" || return 1
  for i in 0 1 2 3; do
    t="${TOOLS[i]}" src="$WORK/src/$t"
    echo "$t, ${COMMITS[i]}"
    mkdir -p "$src" && git init -q --template= "$src" \
      && GIT_TERMINAL_PROMPT=0 git -C "$src" fetch -q --no-tags "https://github.com/devergehq/$t.git" "${BRANCHES[i]}" \
      && git -C "$src" merge-base --is-ancestor "${COMMITS[i]}" FETCH_HEAD && git -C "$src" checkout -q --detach "${COMMITS[i]}" \
      && "$ROOT/scripts/check-pages.sh" "$t" "$src" || return 1
    asks_this_one "$t" "$src"
    node="$(web_of "$t" node)"
    if [[ -n "$node" ]]; then dashboard "$WORK" "$rust" "$t" "$src" "$node" "$(web_of "$t" pnpm)" "$WORK/$t.packages"
    elif [[ -d "$src/web" ]]; then fail "$t has a dashboard, and resources/tools.json does not say so"; fi
    made="$WORK/target/$t/release/$t"
    (cd "$src" && clean "$WORK" "$rust" CARGO_BUILD_JOBS=4 cargo rustc -q --release --locked -p "${PACKAGES[i]}" --bin "$t" \
      --target-dir "$WORK/target/$t" -- -C link-arg="$2") || return 1
    [[ -z "$node" ]] || dashboard_in "$made" "$src/web/.output/public" || fail "$t: its dashboard is not in the program"
    asks_no_other "$made" "$2" || fail "$t would ask another app than this trial's for a sign-in"
    cp "$made" "$1/$t" || return 1
  done
}

build() { # [--asks] <empty folder>
  local asks=""
  if [[ "${1:-}" == --asks ]]; then
    # Another identifier, because macOS asks only once for each app.
    asks=1 ID="${ID/trial/asks}" NAME="${NAME/trial/asks}"; shift
  fi
  local root out pack
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || exit 1
  ROOT="$root"
  [[ -f "$root/scripts/bundle-mac.sh" ]] || fail "build needs Millryte's repository"
  [[ -d "${1:-}" && -z "$(ls -A "$1")" ]] || fail "build needs a folder that is empty"
  out="$(cd "$1" && pwd -P)" && pack="$out/$NAME"
  mkdir -p "$pack/tmp" "$out/tools" && chmod 700 "$pack" || exit 1
  table > "$out/table.json"
  local t wall="$out/wall.o"
  cc -c -Wall -Werror -DDIR="\"$PLACE/$NAME\"" -o "$wall" "$root/scripts/trial-tool.c" || fail "what keeps the tools in cannot be built"
  if [[ -n "$asks" ]]; then
    cargo rustc -q --release --manifest-path "$root/Cargo.toml" --bin stand-in -- -C link-arg="$wall" || fail "the stand-in cannot be built"
    for t in "${TOOLS[@]}"; do cp "${CARGO_TARGET_DIR:-$root/target}/release/stand-in" "$out/tools/$t" || exit 1; done
  else
    # shellcheck source=scripts/release-lib.sh
    . "$root/scripts/release-lib.sh"
    real_tools "$out/tools" "$wall" || fail "the tools cannot be built"
  fi
  # A release build has no hooks for tests in it.
  PROFILE=release "$root/scripts/bundle-mac.sh" --test "$ID" "$out/table.json" "$out/tools" "$pack" || fail "the app cannot be built"
  sed -e "s/^ID=.*/ID=$ID/" -e "s/^NAME=.*/NAME=$NAME/" "$root/scripts/trial.sh" > "$pack/trial.sh" && chmod 755 "$pack/trial.sh" || exit 1
  echo "$ID" > "$pack/trial"
  uuidgen > "$pack/build" || exit 1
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

DIR="$PLACE/$NAME"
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
# that macOS has started, and for such ones `lsof` is asked which file they run. Whoever starts a program under a made-up name from this
# folder is ended with it: nobody does that by accident.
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

runs() { [[ "$(within 10 "${CLEAN[@]}" "$APP/Contents/Helpers/millryte" status 2>/dev/null)" == *"TEST COPY"* ]]; }
show() {
  is_ours || fail "$DIR is not there, or not this trial's"
  facts; ready
  if no_job; then look_ports; that "nobody uses its ports" test -z "$FOUND"; fi
  [[ $BAD == 0 ]] || fail "not started"
  cp "$DIR/build" "$DIR/shown" || exit 1
  within 60 "${CLEAN[@]}" "$APP/Contents/MacOS/Millryte" || fail "macOS did not start it. Run \`end\` before you try again"
  that "it runs, and says that it is a test copy" soon 25 runs
  exit $BAD
}

# With nothing of this terminal's settings, so that no store, key or session of the user gets in.
run() { # <tool or millryte> <argument...>
  local t="$1"; shift
  [[ " ${TOOLS[*]} millryte " == *" $t "* ]] || fail "there is no command $t in this trial"
  # `millryte call` is the launcher's. Everything else of it is the app's own.
  if [[ "$t" == millryte && "${1:-}" != call ]]; then exec "${CLEAN[@]}" "$APP/Contents/Helpers/millryte" "$@"; fi
  mkdir -p "$DIR/bin" && ln -sfn ../.millryte/launcher "$DIR/bin/$t" || exit 1
  cd "$DIR" && exec env -i HOME="$DIR" PATH="$DIR/bin:/usr/bin:/bin" LANG=en_US.UTF-8 CLAUDE_CODE_SESSION_ID="${TRIAL_AS:-trial}" "$DIR/bin/$t" "$@"
}

records() { # <word>
  [[ "${1:-}" =~ ^[a-z]+$ ]] || fail "records needs a word of small letters"
  local w="$1"
  (run floor join --project trial --area "$w") && (run floor say "made up: $w") \
    && (run rulebook propose --statement "Made up: $w" --prevents "Nothing" --stages build --scope trial --why "A trial" --evidence "Made up") \
    && (run drafting-desk session new --title "Made up: $w" --source-text "Nothing") \
    && (run review-desk review open --repo "trial/$w" --pr 1 --head 1111111111111111111111111111111111111111 --title "Made up: $w")
}

# What a stand-in and a tool say to each other: one line of JSON each. macOS brings all of this along. The path of a socket may have 103
# bytes, so it is named from inside its folder.
SAYS='use strict; use warnings; use JSON::PP; use IO::Socket::UNIX; use IO::Handle; $| = 1;
  my ($do, $dir, $word) = @ARGV; my $json = JSON::PP->new->canonical;
  chdir "$dir/.millryte" or die "the app has not made its folder yet: use `show` first\n";
  sub asks { my ($at, $ask) = @_;
    my $c = IO::Socket::UNIX->new(Peer => $at) or die "nobody answers at $at\n";
    local $SIG{ALRM} = sub { die "no answer in 90 seconds\n" }; alarm 90;
    print $c $json->encode($ask), "\n"; $c->flush; my $said = <$c>; alarm 0;
    defined $said or die "it hung up without an answer\n"; return $json->decode($said) }
'

# One session, which is always ready. It ends when the folder of the trial is gone.
allele() {
  exec /usr/bin/perl -e "$SAYS"'my $at = "stand-in-allele.sock"; my $log = "$dir/typed.log";
    die "a stand-in runs already\n" if IO::Socket::UNIX->new(Peer => $at);
    die "$at is no socket, so it stays\n" if (-e $at || -l $at) && (-l $at || !-S $at);
    unlink $at; umask 077; $SIG{CHLD} = "IGNORE"; $SIG{PIPE} = "IGNORE";
    my $l = IO::Socket::UNIX->new(Local => $at, Listen => 20) or die "$at cannot be made: $!\n";
    print "the stand-in answers\n";
    while (-e "$dir/trial") {
      my $in = ""; vec($in, fileno($l), 1) = 1; next unless select($in, undef, undef, 1) > 0;
      my $c = $l->accept or next; next if fork; close $l;
      while (my $line = <$c>) {
        my $v = eval { $json->decode($line) } or last; my $op = $v->{op} // ""; my $id = $v->{session_id} // "";
        my $one = { session_id => "trial", name => "Trial", project => "trial", state => "idle", input => "deliverable_now",
          turn => 1, state_age_secs => 5, reply_to => undef };
        my $no = { result => "error", code => "session_not_found", message => "It is not here" }; my $say;
        if ($op eq "hello") { $say = { result => "hello", granted => $v->{capabilities}, prompt_guards => ["unsent_text"] } }
        elsif ($op eq "sessions_list") { $say = { result => "sessions", sessions => [$one] } }
        elsif ($id ne "trial") { $say = $no }
        elsif ($op eq "sessions_status") { $say = { result => "status", session => $one } }
        elsif ($op eq "sessions_prompt") {
          open(my $f, ">>", $log) or last; syswrite $f, $json->encode({ prompt => $v->{prompt} }) . "\n"; close $f;
          $say = { result => "prompted", session => { session_id => "trial" } } }
        else { $say = { result => "error", code => "bad_request", message => "The stand-in does not know this" } }
        print $c $json->encode($say), "\n"; $c->flush;
      }
      exit 0;
    }' allele "$DIR"
}

a_word() { [[ "${1:-}" =~ ^[a-z]+$ ]] || fail "it needs a word of small letters"; }

# The second time stands for a tool that had no answer the first time. The id has the time in it, so that a word can be used again.
notice() { # <word>
  a_word "${1:-}"
  /usr/bin/perl -e "$SAYS"'my $list = asks("sessions.sock", { op => "sessions_list" });
    my $own = $json->decode(do { local $/; open(my $f, "<", "mac.json") or die "mac.json cannot be read\n"; <$f> })->{id} // "";
    my @far = grep { $_->{id} ne $own && $_->{reached} } @{ $list->{macs} // [] };
    @far == 1 or die scalar(@far) . " other Macs are reached, and it has to be one\n";
    my $ask = { op => "sessions_prompt", mac => $far[0]{id}, session_id => "trial", notice => "trial-$word-" . time, prompt => "made up: $word" };
    for my $n (1, 2) { my $said = asks("sessions.sock", $ask); my $is = $said->{result} // "";
      print "$n: ", $json->encode($said), "\n"; $is eq "prompted" or die "it was not given to the other session\n" }
    print "ok    both times it says that the notice was given. Now use `typed $word` on the other Mac\n"' notice "$DIR" "$1"
}

typed() { # <word>
  a_word "${1:-}"
  local n; n="$(grep -cxF "{\"prompt\":\"made up: $1\"}" "$DIR/typed.log" 2>/dev/null)"
  that "the stand-in was given \"$1\" once (it was given ${n:-0} times)" test "${n:-0}" = 1
  exit $BAD
}

# Ends with the trial. The file is opened once, so that `end` can delete it.
watch() {
  local now before=""
  exec >> "$DIR/watch.log" 2>&1
  while is_ours && [[ -x "$APP/Contents/Helpers/millryte" ]]; do
    now="$(within 10 "${CLEAN[@]}" "$APP/Contents/Helpers/millryte" status 2>&1)"
    if [[ "$now" != "$before" ]]; then printf '%s\n%s\n\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$now"; before="$now"; fi
    sleep 1
  done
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
    within $PATIENCE "${CLEAN[@]}" "$APP/Contents/MacOS/Millryte" --unregister; code=$?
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
  # What stands in the place of records that are set aside can only be read. Links are not followed.
  chmod -R u+w "${PLACE:?}/${NAME:?}" 2>/dev/null
  # The mark and this script go last. If anything cannot be deleted, `end` can then be run again.
  if find "${PLACE:?}/${NAME:?}" -mindepth 1 -maxdepth 1 ! -name trial ! -name trial.sh -exec rm -rf -- {} + \
    && [[ -z "$(ls -A "$DIR" | grep -vx -e trial -e trial.sh)" ]]; then rm -rf -- "${PLACE:?}/${NAME:?}"; fi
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
    build) shift; build "$@" ;;
    check) is_ours || fail "$DIR is not there, or not this trial's"; facts; ready; exit $BAD ;;
    show) show ;;
    records | run | watch | allele | notice | typed) is_ours || fail "$DIR is not there, or not this trial's"; "$@" ;;
    end) end ;;
    *) sed -n '2,21p' "${BASH_SOURCE[0]}"; exit 64 ;;
  esac
  exit
}
main "$@"
