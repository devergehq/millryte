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

# Shows the end of the log if it goes wrong.
quietly() { "$@" > "$W/log" 2>&1 || { tail -n 40 "$W/log" >&2; return 1; }; }

# Puts exactly this Node and pnpm into the work folder's bin.
web_programs() { # <node> <pnpm>
  local node="$HOME/.nvm/versions/node/v$1/bin/node"
  [[ -x "$node" ]] || node="$(command -v node || true)"
  [[ -n "$node" && "$("$node" --version)" == "v$1" ]] || fail "Node $1 is not installed"
  # From version 10, pnpm runs install scripts only of the packages that a project allows.
  [[ "${2%%.*}" -ge 10 ]] || fail "pnpm $2 would run the install scripts of every package"
  mkdir -p "$W/bin"
  ln -sf "$node" "$W/bin/node"
  printf '#!/bin/sh\nCOREPACK_HOME=%q COREPACK_ENABLE_NETWORK=0 exec %q %q pnpm@%s "$@"\n' \
    "${COREPACK_HOME:-$HOME/.cache/node/corepack}" "$node" "$(dirname "$node")/corepack" "$2" > "$W/bin/pnpm"
  chmod +x "$W/bin/pnpm"
  [[ "$(cd "$W" && clean "$W" "$RUST" pnpm --version 2>/dev/null)" == "$2" ]] \
    || fail "pnpm $2 is not here. To get it: corepack prepare pnpm@$2"
}

# Whether every file of the dashboard is in the program, byte for byte. Both programs also build without one, and say nothing.
dashboard_in() { # <program> <folder>
  find "$2" -type f -print0 | perl -0ne '
    BEGIN { $program = shift; local $/; open my $f, "<:raw", $program or die; $all = <$f> }
    chomp; local $/; open my $f, "<:raw", $_ or die; my $one = <$f> // "";
    if (index($all, $one) < 0) { print STDERR "not in it: $_\n"; $bad = 1 } END { exit($bad // 0) }' "$1"
}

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
    web_programs "$NODE" "$PNPM"
    # Nuxt also reads the settings in the home folder, which is this build's own.
    cp "$(dirname "$0")/pages-of.mjs" "$W/pages-of.mjs"
    mkdir -p "$W/home"; echo "modules[]=$W/pages-of.mjs" > "$W/home/.nuxtrc"
    # If nobody fills it, the notices say so.
    : > "$OUT/inside/$NAME.packages"
    (cd "$SRC/web" && quietly clean "$W" "$RUST" MILLRYTE_PACKAGES=/dev/null pnpm install --frozen-lockfile \
      && quietly clean "$W" "$RUST" MILLRYTE_PACKAGES="$OUT/inside/$NAME.packages" pnpm run generate) || fail "$NAME: its dashboard cannot be built"
    [[ -s "$SRC/web/.output/public/index.html" ]] || fail "$NAME: there is no dashboard after building it"
    WEB=", \"node\": \"$NODE\", \"pnpm\": \"$PNPM\", \"pnpm_lock\": \"$(sum_of "$SRC/web/pnpm-lock.yaml")\""
  elif get web >/dev/null; then
    fail "$NAME: its dashboard needs a version of Node and of pnpm"
  elif [[ -d "$SRC/web" ]]; then
    fail "$NAME has a dashboard, and the list does not say so"
  fi

  (cd "$SRC" && quietly clean "$W" "$RUST" cargo build -v --release --locked --bin "$NAME" --target-dir "$W/target/$NAME") \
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
