#!/usr/bin/env bash
# The steps of .github/workflows/release.yml, here so that scripts/check-release.sh can try them. Each does one thing:
#
#   tag <tag>             stops unless the tag is this commit's version, set by this commit, and the commit is on main
#   passed                stops unless every run of the checks for this commit has passed, and there is one
#   versions              the Node and the versions of pnpm that the tools need, as lines for $GITHUB_OUTPUT
#   tools                 stops unless everybody can read the commit of each tool
#   build <folder>        the app without the certificate. Says nothing of what the build said
#   wrap <folder> <not-signed|not-packed>     the app in this folder as a zip for the next job. Says its sum
#   save <tag> <file...>  puts files on the draft release of this tag, and makes the draft if there is none
#   fetch <tag> <not-signed|not-packed> <sum> <folder>    gets the app of the job before from the draft
#   certificate           puts the certificate in P12 (password: P12_PASSWORD) into a keychain of its own
#   pack <app> <folder>   scripts/pack-release.sh, with PRIVATE=1 if the app may not be given to others
#   clear <tag>           takes the apps that went from job to job off the draft, if they are there
#
# **Everybody can read what these steps print.** So a failed build does not say why, and a missing licence is not named.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
LIST="$ROOT/resources/tools.json" MAIN=https://github.com/devergehq/millryte
DO="${1:-}"; [[ $# == 0 ]] || shift
needs() { [[ "$1" == "$2" ]] || fail "see the top of this file"; }

# The app on its way from one job to the next. Nobody may take it for a release.
between() { [[ "$1" == not-signed || "$1" == not-packed ]] || fail "see the top of this file"; echo "$1-not-a-release.zip"; }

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

passed) needs $# 0
  COMMIT="$(git -C "$ROOT" rev-parse HEAD)"
  # Not those of a pull request: they test it together with the main branch of that time. One that passed does not hide one that failed.
  RUNS="$(gh api "repos/devergehq/millryte/actions/workflows/ci.yml/runs?head_sha=$COMMIT&per_page=100" --jq ".workflow_runs[]
    | select(.head_sha == \"$COMMIT\" and (.event == \"push\" or .event == \"workflow_dispatch\")) | \"\(.status) \(.conclusion) \(.html_url)\"")" \
    || fail "GitHub does not say whether the checks have passed for this commit"
  [[ -n "$RUNS" ]] || fail "the checks never ran for this commit. Start them on main, and when they have passed, run all jobs again"
  BAD="$(grep -v '^completed success ' <<< "$RUNS" || true)"
  [[ -z "$BAD" ]] || fail "not every run of the checks has passed for this commit. Wait for one that still runs. Look into one that failed, and then
run that one again, because another one does not count for it:
$BAD" ;;

versions) needs $# 0
  NODE="" PNPM=""
  N="$(field "$LIST" tools)"
  for ((i = 0; i < N; i++)); do
    IS="$(field "$LIST" "tools.$i.web.node")" || continue
    [[ -z "$NODE" || "$NODE" == "$IS" ]] || fail "the tools need two versions of Node, and this can only get one"
    NODE="$IS" PNPM+="${PNPM:+ }$(field "$LIST" "tools.$i.web.pnpm")"
  done
  printf 'node=%s\npnpm=%s\n' "$NODE" "$PNPM" ;;

tools) needs $# 0
  WHY="$(not_public "$LIST")" || exit 64
  [[ -z "$WHY" ]] || fail "only what everybody can read is built here:
$WHY" ;;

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
  fi ;;

wrap) needs $# 2
  ZIP="$(between "$2")"
  ditto -c -k --sequesterRsrc --keepParent "$1/Millryte.app" "$1/$ZIP"
  echo "sum=$(sum_of "$1/$ZIP")" ;;

save) [[ $# -ge 2 ]] || fail "see the top of this file"
  TAG="$1"; shift
  # A draft can be published with one click, and at first it has an app that is no release. scripts/publish-release.sh gives it its name.
  TITLE="PRIVATE, do not publish: Millryte $TAG"
  draft "$TAG" || gh release create "$TAG" --draft --verify-tag --title "$TITLE" --generate-notes >/dev/null
  # Again: somebody could have made one in between, with another title.
  draft "$TAG" || fail "there is no draft for $TAG"
  gh release edit "$TAG" --draft --title "$TITLE" >/dev/null
  gh release upload "$TAG" "$@" --clobber ;;

fetch) needs $# 4
  ZIP="$(between "$2")"
  draft "$1" || fail "there is no draft for $1"
  gh release download "$1" --pattern "$ZIP" --dir "$4" || fail "$ZIP is not on the draft. Run all jobs again, not only the one that failed"
  [[ "$3" =~ ^[0-9a-f]{64}$ && "$(sum_of "$4/$ZIP")" == "$3" ]] || fail "it is not the app of the job before"
  ditto -x -k "$4/$ZIP" "$4" ;;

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
  WHY+="$(not_public "$LIST")" || exit 64
  # Why is not said here. Which licences are missing is in built-from.json, on the draft: it names libraries of the tools.
  if [[ -n "$WHY" ]]; then echo "The files are for our own Macs only."; export PRIVATE=1; else unset PRIVATE; fi
  "$ROOT/scripts/pack-release.sh" "$1" "$2" ;;

clear) needs $# 1
  # No release is no fault: then nothing was saved.
  IS="$(gh release list --limit 100 --json tagName --jq '.[].tagName')" || fail "GitHub does not say which releases there are"
  grep -qxF "$1" <<< "$IS" || exit 0
  HAS="$(gh release view "$1" --json assets --jq '.assets[].name')" || fail "GitHub does not say what is on the draft"
  for WHICH in not-signed not-packed; do
    ZIP="$(between "$WHICH")"
    ! grep -qxF "$ZIP" <<< "$HAS" || gh release delete-asset "$1" "$ZIP" --yes
  done ;;

*) fail "see the top of this file" ;;
esac
