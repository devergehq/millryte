#!/bin/bash
# The folder of a real launchd job that a test makes: ~/millryte-test-job-file.<name>, for the job test.millryte.<name>.
#
#   scripts/job-folder.sh make|remove|keep <parent> <launchctl> <name>
#
# <name> is <what>-<process id of the test> or <what>-<process id>-<which>. `make` first removes what killed tests have left.
# `keep` makes it, says "made", and removes it once its input ends. In the home folder and not in TMPDIR, because launchd gives a
# job no access to an external drive: it refuses the job's file there, and does not start a program whose output goes there.
set -u
NAMES='^[a-z]+-([1-9][0-9]*)(-[a-z]+)?$'
say() { echo "job-folder: $*" >&2; }
[[ $# == 4 && "$2" == /* && -d "$2" && -x "$3" && "$4" =~ $NAMES ]] || { say "make|remove|keep <parent> <launchctl> <name>"; exit 64; }
# Five looks a second. A test of this script waits less.
((TRIES = ${JOB_FOLDER_TRIES:-100}))
DO="$1" PARENT="$2" LAUNCHCTL="$3" NAME="$4"

# Only a folder with such a name, that is one and not a link to one, and belongs to this user. Not while its job is there.
remove() { # <name>
  [[ "$1" =~ $NAMES ]] || return 1
  local at="${PARENT:?}/millryte-test-job-file.${1:?}" job k
  job="gui/$(id -u)/test.millryte.$1"
  "$LAUNCHCTL" bootout "$job" >/dev/null 2>&1
  for ((k = 0; k < TRIES; k++)); do "$LAUNCHCTL" print "$job" >/dev/null 2>&1 || break; sleep 0.2; done
  if ((k == TRIES)); then say "the job $job does not end, so its folder stays: $at"; return 1; fi
  # A tool of the job can still write for a moment.
  for ((k = 0; k < 25; k++)); do
    [[ -d "$at" && ! -L "$at" && -O "$at" ]] || break
    rm -rf -- "${at:?}" 2>/dev/null && break
    sleep 0.2
  done
  [[ ! -e "$at" && ! -L "$at" ]] || { say "still there: $at"; return 1; }
}

# A process id can be another program's by now. Then the folder stays until a later run.
left() {
  local at name
  for at in "${PARENT:?}"/millryte-test-job-file.*; do
    name="${at##*/millryte-test-job-file.}"
    [[ -d "$at" && ! -L "$at" && -O "$at" && "$name" =~ $NAMES ]] || continue
    ps -p "${BASH_REMATCH[1]}" >/dev/null 2>&1 || remove "$name"
  done
}

make() { left; mkdir -m 700 "${PARENT:?}/millryte-test-job-file.${NAME:?}"; }

case "$DO" in
  make) make ;;
  remove) remove "$NAME" ;;
  keep)
    # PIPE too: a test that is killed before it has read "made" leaves nobody who listens.
    trap '' INT TERM HUP PIPE
    make || exit 1
    echo made
    read -r _
    remove "$NAME" ;;
  *) say "make, remove or keep"; exit 64 ;;
esac
