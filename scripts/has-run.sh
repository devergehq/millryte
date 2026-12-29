#!/bin/bash
# Whether a test program that ended with 0 has run its tests: scripts/has-run.sh <name> <file with what it said>
# If not, it says why and ends with 1. For test.sh and test-part.sh.
set -uo pipefail
# The programs that have no test. Any other one that runs none has lost its tests, and nobody would notice.
EMPTY=" src/bin/millryte src/bin/helper "

# One that ends in the middle of its tests can still end with 0. So it has to say its own result: one for as many tests as it named at its
# start. A program that a test has started can say its result there, too. One with exactly the same number of tests is not told apart.
# tests/settings.rs names no number, so its tests are counted.
awk '
  /^running [0-9]+ tests?$/ && began == "" { began = $2 }
  /^test [^ ]+ \.\.\. ok$/ { passed++ }
  /^test result: ok/ { n = 0; for (i = 2; i <= NF; i++) if ($i ~ /^(passed|failed|ignored|measured);?$/) n += $(i - 1); results[n] = 1 }
  END { if (began == "") began = passed; exit !((began + 0) in results) }' "$2" || { echo "== $1 ended before its tests were over."; exit 1; }

# test.sh writes a name with "-" for "/". The second kind of line is how tests/settings.rs says it, which is not Rust's own kind of test.
[[ "$EMPTY" == *" ${1//-//} "* ]] || grep -qE '^running [1-9][0-9]* tests?$|^test [^ ]+ \.\.\. ok$' "$2" || {
  echo "== $1 ran no test. If it has none, name it in EMPTY, at the top of $0."; exit 1; }
