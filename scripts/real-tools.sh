#!/usr/bin/env bash
# Make what the test with the real tools needs: every tool of a release, a throwaway newer version of each, and made-up stores.
#
#   scripts/real-tools.sh <Millryte.app> <folder>
#   MILLRYTE_TEST_REAL=<folder> cargo test --test program -- --ignored --nocapture real_tools
#
# The app is one that scripts/bundle-mac.sh --release made from the same resources/tools.json. The folder is new and empty.
#
#   old/<tool>    from the app
#   new/<tool>    the same commit, with one small step to a store version that is one higher. Never given to anyone. It has no dashboard
#   <tool>.db     what the old version left, all made up. The desks' own code writes these and their confirmations (tests/real/). The
#                 rulebook's comes from its own tests, and the Floor begins with none
#
# The step is real: it adds a table. Raising only the number is not enough, because a tool may then make all its tables again and fail
# at the first one. If a tool has changed so much that its step no longer fits, this stops and names the tool.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
[[ $# == 2 && -d "$1/Contents/Helpers" && -d "$2" ]] || fail "see the top of this file"
APP="$(cd "$1" && pwd)" OUT="$(cd "$2" && pwd)" LIST="$ROOT/resources/tools.json"
[[ -z "$(ls -A "$OUT")" ]] || fail "$OUT is not empty"

W="$(new_folder)"
trap 'rm -rf "$W"' EXIT
trap 'exit 130' INT TERM HUP
no_settings_above "$W"
RUST="$(rust_folder "$(rust_version "$ROOT")")"
mkdir "$OUT/old" "$OUT/new"

# Each has to fit exactly once.
change() { # <tool> <file> <substitution>
  perl -0pi -e "(($3) || 0) == 1 or die qq(\n)" "$2" || fail "$1: the step to a newer store no longer fits its code"
}
export TABLE="CREATE TABLE IF NOT EXISTS made_up_step (id INTEGER PRIMARY KEY);"

# shellcheck disable=SC2016  # The text is for perl.
step() { # <tool>
  case "$1" in
    drafting-desk)
      change "$1" crates/store/src/schema.rs 's/^pub const SCHEMA_VERSION: i64 = \K\d+/$& + 1/gme'
      change "$1" crates/store/src/schema.rs 's/^pub const SCHEMA: &str = r#"\n\K/$ENV{TABLE}\n/gm' ;;
    review-desk)
      # One more after the last.
      change "$1" crates/store/src/migrations.rs 's/^        version: (\d+),\n(?:(?!^        version: ).)*?^    \},\n\K(?=\];)/
        my $n = $1 + 1; "    Migration { version: $n, name: \"made-up-step\", sql: \"$ENV{TABLE}\" },\n"/gmse' ;;
    floor)
      change "$1" src/store.rs 's/^pub const VERSION: i64 = \K\d+/$& + 1/gme'
      change "$1" src/store.rs 's/^const SCHEMA: &str = "\n\K/$ENV{TABLE}\n/gm' ;;
    rulebook)
      change "$1" src/store.rs 's/^const VERSION: i64 = \K\d+/$& + 1/gme'
      # Its own last step runs for every older store, so that one must not run again.
      change "$1" src/store.rs 's/^ *\Ktx\.execute_batch\(MACS\)\?;/if now < 2 { $& } tx.execute_batch("$ENV{TABLE}")?;/gm' ;;
    *) fail "nobody has written a step for $1" ;;
  esac
}

N="$(field "$LIST" tools)"
for ((i = 0; i < N; i++)); do
  NAME="$(field "$LIST" "tools.$i.name")" COMMIT="$(field "$LIST" "tools.$i.commit")"
  [[ "$(field "$APP/Contents/Resources/built-from.json" "tools.$i.commit")" == "$COMMIT" ]] \
    || fail "$NAME in the app is not the one in resources/tools.json"
  echo "$NAME"
  cp "$APP/Contents/Helpers/$NAME" "$OUT/old/$NAME"
  mkdir -p "$W/src/$NAME" && cd "$W/src/$NAME"
  git init -q --template= .
  on_main . "$(field "$LIST" "tools.$i.repository")" "$COMMIT"
  git checkout -q --detach "$COMMIT"
  build() { clean "$W" "$RUST" cargo "$@" -q --release --locked --target-dir "$W/target/$NAME"; }
  case "$NAME" in
    # Before the step, so it is the listed version's.
    *-desk)
      mkdir -p crates/store/examples
      cp "$ROOT/tests/real/$NAME.rs" crates/store/examples/made_up.rs
      build build -p "$NAME-store" --example made_up
      clean "$W" "$RUST" "$W/target/$NAME/release/examples/made_up" "$OUT/$NAME.db" ;;
    # With an active rule, which was signed in the test that made it.
    rulebook) cp tests/made-by-0.1.3.db "$OUT/rulebook.db" ;;
  esac
  step "$NAME"
  build build --bin "$NAME"
  cp "$W/target/$NAME/release/$NAME" "$OUT/new/$NAME"
done
echo "$OUT"
