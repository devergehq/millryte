#!/usr/bin/env bash
# The steps of .github/workflows/release.yml, here so that scripts/check-release.sh can try them. Each does one thing:
#
#   tag <tag>             stops unless the tag is this commit's version, set by this commit, and the commit is on main
#   versions              the Node and the versions of pnpm that the tools need, as lines for $GITHUB_OUTPUT
#   sources <folder>      copies the tools' repositories that not everybody can read. TOKEN can read them
#   build <folder>        the app without the certificate, as a zip. Says its sum, and nothing of what the build said
#   save <tag> <file...>  puts files on the draft release of this tag, and makes the draft if there is none
#   fetch <tag> <sum> <folder>    gets the unsigned app back from the draft
#   certificate           puts the certificate in P12 (password: P12_PASSWORD) into a keychain of its own
#   pack <app> <folder>   scripts/pack-release.sh, with PRIVATE=1 if the app may not be given to others
#   clear <tag>           takes the unsigned app off the draft, if it is there
#
# **Everybody can read what these steps print.** Two of the tools can be private, so nothing of theirs may be in it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
LIST="$ROOT/resources/tools.json" MAIN=https://github.com/devergehq/millryte UNSIGNED=not-signed-not-a-release.zip
DO="${1:-}"; [[ $# == 0 ]] || shift
needs() { [[ "$1" == "$2" ]] || fail "see the top of this file"; }

# Only a draft. A release that people can see is never touched.
draft() { # <tag>. Fails if there is no release
  local is; is="$(gh release view "$1" --json isDraft --jq .isDraft 2>/dev/null)" || return 1
  [[ "$is" == true ]] || fail "$1 is not a draft any more, and is not changed"
}

case "$DO" in
tag) needs $# 1
  [[ "$1" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "a tag for a release looks like v1.2.3"
  one_commit "$ROOT"
  VERSION="$(package_version < "$ROOT/Cargo.toml")"
  [[ "$1" == "v$VERSION" ]] || fail "the tag is $1, and this commit is version $VERSION"
  on_main "$ROOT" "$MAIN" "$(git -C "$ROOT" rev-parse HEAD)"
  set_here "$ROOT" "$VERSION" ;;

versions) needs $# 0
  NODE="" PNPM=""
  N="$(field "$LIST" tools)"
  for ((i = 0; i < N; i++)); do
    IS="$(field "$LIST" "tools.$i.web.node")" || continue
    [[ -z "$NODE" || "$NODE" == "$IS" ]] || fail "the tools need two versions of Node, and this can only get one"
    NODE="$IS" PNPM+="${PNPM:+ }$(field "$LIST" "tools.$i.web.pnpm")"
  done
  printf 'node=%s\npnpm=%s\n' "$NODE" "$PNPM" ;;

sources) needs $# 1
  # Git would otherwise keep the token in the keychain, where the build could find it.
  G=(git -c credential.helper=)
  export GIT_TERMINAL_PROMPT=0
  ASK="$(new_folder)"; trap 'rm -rf "$ASK"' EXIT
  printf '#!/bin/sh\nprintf "%%s\\n" "$TOKEN"\n' > "$ASK/ask"; chmod +x "$ASK/ask"
  N="$(field "$LIST" tools)"
  for ((i = 0; i < N; i++)); do
    NAME="$(field "$LIST" "tools.$i.name")" FROM="$(field "$LIST" "tools.$i.repository")"
    if GIT_ASKPASS=/usr/bin/false "${G[@]}" ls-remote -q "$FROM" HEAD >/dev/null 2>&1; then echo "$NAME: everybody can read it"; continue; fi
    [[ -n "${TOKEN:-}" ]] || fail "$NAME cannot be read, and there is no token"
    GIT_ASKPASS="$ASK/ask" "${G[@]}" clone -q --bare "${FROM/:\/\//://x-access-token@}" "$1/$NAME.git" >/dev/null 2>&1 \
      || fail "$NAME cannot be read with this token"
    # From here on, its address means the copy.
    git config --global "url.$1/$NAME.git.insteadOf" "$FROM"
    echo "$NAME: copied"
  done ;;

build) needs $# 1
  LOG="$(new_folder)"; trap 'rm -rf "$LOG"' EXIT
  if ! SIGN_ID=- "$ROOT/scripts/bundle-mac.sh" --release "$1" > "$LOG/log" 2>&1; then
    # Only words from the list, which everybody can read. Never a line of the log.
    AT="the preparations"
    N="$(field "$LIST" tools)"
    for ((i = 0; i < N; i++)); do
      NAME="$(field "$LIST" "tools.$i.name")"
      ! grep -qxF "$NAME $(field "$LIST" "tools.$i.version"), $(field "$LIST" "tools.$i.commit")" "$LOG/log" || AT="$NAME"
    done
    ! grep -qxF "Millryte $(package_version < "$ROOT/Cargo.toml"), $(git -C "$ROOT" rev-parse HEAD)" "$LOG/log" || AT="Millryte itself"
    fail "the build stopped at: $AT. Why is not said here, because everybody can read this. The same commit says it on a Mac of ours:
  SIGN_ID=- scripts/bundle-mac.sh --release <folder>"
  fi
  ditto -c -k --sequesterRsrc --keepParent "$1/Millryte.app" "$1/$UNSIGNED"
  echo "sum=$(sum_of "$1/$UNSIGNED")" ;;

save) [[ $# -ge 2 ]] || fail "see the top of this file"
  TAG="$1"; shift
  draft "$TAG" || gh release create "$TAG" --draft --verify-tag --title "Millryte $TAG" --generate-notes >/dev/null
  # Again: somebody could have made one in between.
  draft "$TAG" || fail "there is no draft for $TAG"
  gh release upload "$TAG" "$@" --clobber ;;

fetch) needs $# 3
  draft "$1" || fail "there is no draft for $1"
  gh release download "$1" --pattern "$UNSIGNED" --dir "$3" || fail "the unsigned app is not on the draft. Run all jobs again, not only the one that failed"
  [[ "$2" =~ ^[0-9a-f]{64}$ && "$(sum_of "$3/$UNSIGNED")" == "$2" ]] || fail "it is not the app that was built"
  ditto -x -k "$3/$UNSIGNED" "$3" ;;

certificate) needs $# 0
  # It changes where this user's keychains are looked for.
  [[ "${GITHUB_ACTIONS:-}" == true ]] || fail "only for GitHub's own Macs"
  [[ -n "${P12:-}" && -n "${P12_PASSWORD:-}" ]] || fail "MACOS_CERT_P12 or MACOS_CERT_PASSWORD is not set"
  K="$RUNNER_TEMP/millryte.keychain-db" PW="$(uuidgen)"
  security create-keychain -p "$PW" "$K"
  security set-keychain-settings -lut 7200 "$K"
  security unlock-keychain -p "$PW" "$K"
  FILE="$(new_folder)"; trap 'rm -rf "$FILE"' EXIT
  printf '%s' "$P12" | /usr/bin/base64 --decode > "$FILE/p12"
  security import "$FILE/p12" -k "$K" -P "$P12_PASSWORD" -f pkcs12 -T /usr/bin/codesign >/dev/null
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PW" "$K" >/dev/null
  OLD=(); while read -r LINE; do LINE="${LINE#\"}"; OLD+=("${LINE%\"}"); done < <(security list-keychains -d user)
  security list-keychains -d user -s "$K" ${OLD[@]+"${OLD[@]}"}
  IS="$(security find-identity -v -p codesigning "$K" | sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Developer ID Application: .*/\1/p')"
  [[ "$IS" =~ ^[0-9A-F]{40}$ ]] || fail "there has to be one valid Developer ID Application certificate in MACOS_CERT_P12"
  echo "SIGN_ID=$IS" >> "$GITHUB_ENV" ;;

pack) needs $# 2
  WHY="$(not_for_others "$1/Contents/Resources/built-from.json")" || exit 64
  # Which licences is in built-from.json, on the draft. Not here: it names libraries of the tools.
  if [[ -n "$WHY" ]]; then echo "A licence is missing, so the files are for our own Macs only."; export PRIVATE=1; else unset PRIVATE; fi
  "$ROOT/scripts/pack-release.sh" "$1" "$2" ;;

clear) needs $# 1
  # No release is no fault: then nothing was saved.
  IS="$(gh release list --limit 100 --json tagName --jq '.[].tagName')" || fail "GitHub does not say which releases there are"
  grep -qxF "$1" <<< "$IS" || exit 0
  HAS="$(gh release view "$1" --json assets --jq '.assets[].name')" || fail "GitHub does not say what is on the draft"
  ! grep -qxF "$UNSIGNED" <<< "$HAS" || gh release delete-asset "$1" "$UNSIGNED" --yes ;;

*) fail "see the top of this file" ;;
esac
