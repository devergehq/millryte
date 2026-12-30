#!/usr/bin/env bash
# Build the tools of a release, each from a fresh copy of the commit that the list names.
#
#   scripts/build-tools.sh <list> <version of Rust> <work folder> <where to put the programs>
#
# The list is resources/tools.json. The work folder is new and empty, and whoever made it removes it. scripts/bundle-mac.sh
# --release does both.
#
# It stops if a commit is not on the main branch of its repository, a tool's pages can change something else than
# resources/mac-commands.txt lists, a program says another version, a dashboard is missing or a
# version of Rust, Node or pnpm is not on this Mac. It installs none of them. Beside the programs it writes built-from.json, and into
# the folder `inside` what they are made of, for scripts/notices.pl.
set -euo pipefail
. "$(dirname "$0")/release-lib.sh"
[[ $# == 4 ]] || fail "see the top of this file"
LIST="$1" RUST_IS="$2" W="$(cd "$3" && pwd -P)" OUT="$(cd "$4" && pwd -P)"
[[ -z "$(ls -A "$W")" ]] || fail "$W is not empty"
no_settings_above "$W"
mkdir "$OUT/inside"
RUST="$(rust_folder "$RUST_IS")"

N="$(field "$LIST" tools)" || fail "$LIST has no tools"
BUILT=""
for ((i = 0; i < N; i++)); do
  get() { field "$LIST" "tools.$i.$1"; }
  NAME="$(get name)" && VERSION="$(get version)" && COMMIT="$(get commit)" && FROM="$(get repository)" \
    || fail "tool $i needs a name, a version, a commit and a repository"
  [[ "$NAME" =~ ^[a-z-]+$ ]] || fail "not a name: $NAME"
  [[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail "$NAME: not a whole commit: $COMMIT"
  echo "$NAME $VERSION, $COMMIT"
  SRC="$W/src/$NAME"
  mkdir -p "$SRC"
  git init -q --template= "$SRC"
  on_main "$SRC" "$FROM" "$COMMIT"
  # Without the settings of whoever runs this: they can change files on the way.
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null git -C "$SRC" checkout -q --detach "$COMMIT"
  "$(dirname "$0")/check-pages.sh" "$NAME" "$SRC" || fail "$NAME: its pages and the list for other Macs do not fit"

  WEB=""
  if NODE="$(get web.node)" && PNPM="$(get web.pnpm)"; then
    dashboard "$W" "$RUST" "$NAME" "$SRC" "$NODE" "$PNPM" "$OUT/inside/$NAME.packages"
    WEB=", \"node\": \"$NODE\", \"pnpm\": \"$PNPM\", \"pnpm_lock\": \"$(sum_of "$SRC/web/pnpm-lock.yaml")\""
  elif get web >/dev/null; then
    fail "$NAME: its dashboard needs a version of Node and of pnpm"
  elif [[ -d "$SRC/web" ]]; then
    fail "$NAME has a dashboard, and the list does not say so"
  fi

  (cd "$SRC" && quietly "$W/log" clean "$W" "$RUST" cargo build -v --release --locked --bin "$NAME" --target-dir "$W/target/$NAME") \
    || fail "$NAME cannot be built"
  # In the commands that ran, because the setting can come from several places. The tools survive a lost connection by catching a
  # panic.
  ! grep -q "panic=abort" "$W/log" || fail "$NAME is built with panic = \"abort\""
  P="$W/target/$NAME/release/$NAME"
  [[ -z "$WEB" ]] || dashboard_in "$P" "$SRC/web/.output/public" || fail "$NAME: its dashboard is not in the program"
  SAYS="$(clean "$W" "$RUST" MILLRYTE_SAFE_MODE=1 "$P" --version </dev/null)" || fail "$NAME does not say its version"
  [[ "${SAYS##* }" == "$VERSION" ]] || fail "$NAME says its version is ${SAYS##* }, and the list says $VERSION"
  cp "$P" "$OUT/$NAME"
  inside "$SRC" "$OUT/inside/$NAME" clean "$W" "$RUST"
  BUILT+="${BUILT:+,}
    { \"name\": \"$NAME\", \"version\": \"$VERSION\", \"commit\": \"$COMMIT\", \"repository\": \"$FROM\",
      \"cargo_lock\": \"$(sum_of "$SRC/Cargo.lock")\"$WEB }"
done
printf '[%s\n  ]' "$BUILT" > "$OUT/built-from.json"
