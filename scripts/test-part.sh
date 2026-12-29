#!/bin/bash
# Runs one part of the tests, one file after the other, as `cargo test` does. GitHub gives each part a Mac of its own.
#
#   scripts/test-part.sh <part>     the parts are named in `takes`, below
#   scripts/test-part.sh --check    whether .github/workflows/ci.yml runs each part, once
#
# "rest" is what no other part names, so a new file and a new test are in it by themselves. All parts together are `cargo test`.
set -euo pipefail
cd "$(dirname "$0")/.."

# What a part takes: files, or tests of a file as <file>:<test>. The rest of such a file is in "rest", too.
PARTS="update helper rest"
# The programs that have no test. Any other one that runs none has lost its tests, and nobody would notice.
EMPTY=" src/bin/millryte src/bin/helper "
takes() {
  case "$1" in
    update) echo program:killed_at_every_step_it_ends_whole update ;;
    helper) echo helper mcp launcher far across tools ;;
    rest) ;;
    *) return 1 ;;
  esac
}

if [[ "${1:-}" == --check ]]; then
  # The list of parts in the workflow: `part: [a, b]`.
  THERE="$(sed -n 's/^ *part: \[\(.*\)\]$/\1/p' .github/workflows/ci.yml | tr -d ' ' | tr ',' '\n' | sort)"
  [[ "$THERE" == "$(tr ' ' '\n' <<< "$PARTS" | sort)" ]] || { echo "ci.yml does not run each part once. The parts are: $PARTS"; exit 1; }
  exit
fi
[[ $# == 1 ]] && MINE="$(takes "$1")" || { sed -n '2,7s/^# \{0,1\}//p' "$0"; exit 64; }

# A build or a test that hangs must not take the whole job with it: GitHub ends that after 20 minutes, and then nobody may hear which it was.
# The longest program needs about 4 minutes there, and the longest part 12.
ONE=600 TOGETHER=1020
left() { local L=$((TOGETHER - SECONDS)); ((L < ONE)) || L=$ONE; ((L > 0)) || L=1; echo "$L"; }

mkdir -p target
scripts/within.pl "$(left)" cargo test --locked --no-run 2>&1 | tee target/part-build.txt
# "<name> <program>": tests/update.rs is "update", and src/bin/helper.rs is "src/bin/helper".
ALL="$(sed -n 's/^ *Executable \(unittests \)\{0,1\}\([^ ]*\)\.rs (\(.*\))$/\2 \3/p' target/part-build.txt | sed 's|^tests/||')"
[[ -n "$ALL" ]] || { echo "It names no test programs."; exit 1; }
# A line that does not fit the pattern above would leave its tests out, and nobody would notice.
[[ "$(grep -c '^ *Executable' target/part-build.txt)" == "$(wc -l <<< "$ALL" | tr -d ' ')" ]] || {
  echo "Not every test program of cargo's list is understood:"; grep '^ *Executable' target/part-build.txt; exit 1; }

# Whether a program has said its own result: one for as many tests as it named at its start. A program that a test has started can say its
# result there, too. One with exactly the same number of tests is not told apart. tests/settings.rs names no number, so its tests are counted.
said_its_result() { # <what it said>
  awk '
    /^running [0-9]+ tests?$/ && began == "" { began = $2 }
    /^test [^ ]+ \.\.\. ok$/ { passed++ }
    /^test result: ok/ { n = 0; for (i = 2; i <= NF; i++) if ($i ~ /^(passed|failed|ignored|measured);?$/) n += $(i - 1); results[n] = 1 }
    END { if (began == "") began = passed; exit !((began + 0) in results) }' "$1"
}

FAILED=""
run() { # <name> <program> [<arguments>]
  local LIMIT BEGAN DATE CODE=0 OUT=target/part-output.txt
  echo; echo "== $1 ${*:3}"
  LIMIT="$(left)"
  BEGAN=$SECONDS DATE="$(date +%s)"
  # Not through a pipe: a program that a test leaves behind would keep it open, and this would wait for that one.
  scripts/within.pl "$LIMIT" "$2" "${@:3}" < /dev/null > "$OUT" 2>&1 || CODE=$?
  cat "$OUT"
  if [[ $CODE == 0 ]]; then
    # One that ends in the middle of its tests can still end with 0.
    said_its_result "$OUT" || { echo "== $1 ended before its tests were over."; FAILED+=" $1"; return 0; }
    # The second is how tests/settings.rs says it, which is not Rust's own kind of test.
    [[ "$EMPTY" == *" $1 "* ]] || grep -qE '^running [1-9][0-9]* tests?$|^test [^ ]+ \.\.\. ok$' "$OUT" || {
      echo "== $1 ran no test. If it has none, name it in EMPTY, at the top of $0."; FAILED+=" $1"; }
    return 0
  fi
  FAILED+=" $1"
  # With 101 it has said itself which tests failed.
  if [[ $CODE == 124 ]]; then echo "== $1 was ended after $LIMIT seconds."
  elif [[ $CODE -gt 128 && $CODE -lt 160 ]]; then echo "== $1 was ended by signal $((CODE - 128)) (SIG$(kill -l $((CODE - 128)))) after $((SECONDS - BEGAN)) seconds."
  elif [[ $CODE != 101 ]] || ! grep -q '^test result: ' "$OUT"; then echo "== $1 ended with exit code $CODE after $((SECONDS - BEGAN)) seconds, without a result."
  else return 0; fi
  # On a developer's Mac only if it is asked for.
  [[ $CODE -le 128 || $CODE -ge 160 || ( "${GITHUB_ACTIONS:-}" != true && -z "${CRASH_REPORT:-}" ) ]] || scripts/within.pl 45 scripts/crash.pl "$2" "$DATE" || true
  echo "These tests had not ended, or not begun. They begin in this order, so it was at one of the first:"
  scripts/within.pl 20 "$2" --list "${@:3}" < /dev/null 2> /dev/null | sed -n 's/: test$//p' \
    | grep -vxF -f <(sed -nE 's/^.*test ([^ ]+)( - should panic)? \.\.\. (ok|FAILED|ignored).*$/\1/p' "$OUT") || echo "(it names none)"
}
# A name that is gone would leave its part with nothing to do, and nobody would notice.
for P in $PARTS; do
  for T in $(takes "$P"); do
    F="${T%%:*}"
    PROGRAM="$(sed -n "s|^$F ||p" <<< "$ALL")"
    [[ -n "$PROGRAM" ]] || { echo "There is no tests/$F.rs, which the part $P names."; exit 1; }
    # Not in one pipe: grep stops at the first hit, and the program's broken pipe would then count as "not there".
    [[ "$T" != *:* ]] || { LIST="$("$PROGRAM" --list 2>/dev/null)" && grep -qxF "${T#*:}: test" <<< "$LIST"; } || { echo "tests/$F.rs has no test ${T#*:}, which the part $P names."; exit 1; }
  done
done

if [[ "$1" == rest ]]; then
  TAKEN=" $(for P in $PARTS; do takes "$P"; done | xargs) "
  while read -r NAME PROGRAM; do
    [[ "$TAKEN" != *" $NAME "* ]] || continue
    SKIP=()
    for T in $TAKEN; do [[ "$T" != "$NAME:"* ]] || SKIP+=(--skip "${T#*:}"); done
    # With --exact: --skip would also leave out a test whose name only begins like this one.
    run "$NAME" "$PROGRAM" ${SKIP[@]+--exact "${SKIP[@]}"}
  done <<< "$ALL"
  scripts/within.pl "$(left)" cargo test --locked --doc || FAILED+=" doc"
else
  for F in $(tr ' ' '\n' <<< "$MINE" | sed 's/:.*//' | sort -u); do
    ONLY=()
    for T in $MINE; do [[ "$T" != "$F:"* ]] || ONLY+=("${T#*:}"); done
    run "$F" "$(sed -n "s|^$F ||p" <<< "$ALL")" ${ONLY[@]+--exact "${ONLY[@]}"}
  done
fi
echo
[[ -z "$FAILED" ]] || { echo "Failed:$FAILED"; exit 1; }
echo "Every test of the part $1 has passed."
