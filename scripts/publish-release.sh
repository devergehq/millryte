#!/usr/bin/env bash
# Make the draft release of a version visible to everybody. Only after the maintainer's yes, and never with the button on GitHub,
# which checks nothing.
#
#   scripts/publish-release.sh <tag>
#
# Run it with the commit of the tag checked out. It gets the files from the draft and believes nothing that the draft says about
# them. It stops if
#   - the tag, here and at GitHub, is not this commit, which set the version and is on main
#   - the checks have not passed for this commit
#   - release.yml can read private tools. It could until 0.15.0, and may not again: see docs/app.md
#   - the draft does not have exactly the three files of a version for everybody, or a sum is wrong
#   - the app was built from something else, a licence is missing, or not everybody can read the commit of each tool today
#   - it is not signed by Deverge, or Apple has not checked it
#   - the draft changed meanwhile
#   - a newer version is out: every app would be offered the older one
# There is no way around any of it. The text of the draft is not published: GitHub writes it anew.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
[[ $# == 1 ]] || fail "see the top of this file"
TAG="$1" REPO=devergehq/millryte

"$ROOT/scripts/on-github.sh" tag "$TAG"
COMMIT="$(git -C "$ROOT" rev-parse HEAD)"
# A tag with a text of its own has the commit in a second line.
AT="$(GIT_TERMINAL_PROMPT=0 git ls-remote "https://github.com/$REPO" "refs/tags/$TAG" "refs/tags/$TAG^{}" | tail -n 1 | cut -f1)"
[[ "$AT" == "$COMMIT" ]] || fail "at GitHub $TAG is ${AT:-not there}, and here is $COMMIT"
"$ROOT/scripts/on-github.sh" passed

# So that nobody forgets it. A comment may name them.
JOBS="$(sed 's/^ *#.*//' "$ROOT/.github/workflows/release.yml")"
! grep -qiE 'TOOLS_READ_TOKEN|release-build|on-github\.sh +sources' <<< "$JOBS" \
  || fail "release.yml can still read private tools. Take that out first: \"What may be given to everybody\" in docs/app.md"

LIST="$ROOT/resources/tools.json"
WHY="$(not_public "$LIST")" || exit 64
[[ -z "$WHY" ]] || fail "This version may not be given to others:
$WHY"

# With the time and the sum that GitHub has of each file, so that a change shows.
draft() {
  gh release view "$TAG" -R "$REPO" --json isDraft,assets \
    --jq '"\(.isDraft)", (.assets | sort_by(.name)[] | "\(.name) \(.id) \(.size) \(.updatedAt) \(.digest)")' || fail "there is no draft for $TAG"
}
IS="$(draft)"
[[ "$(head -n 1 <<< "$IS")" == true ]] || fail "$TAG is not a draft"
NAME="Millryte-$TAG-macos"
[[ "$(sed 1d <<< "$IS" | cut -d' ' -f1 | sort | xargs)" == "$NAME.built-from.json $NAME.zip $NAME.zip.sha256" ]] \
  || fail "the draft does not have exactly the three files of a version for everybody"

TMP="$(new_folder)"; trap 'rm -rf "$TMP"' EXIT
trap 'exit 130' INT TERM HUP
gh release download "$TAG" -R "$REPO" --dir "$TMP" || fail "the files of the draft cannot be read"
[[ "$(cat "$TMP/$NAME.zip.sha256")" == "$(sum_of "$TMP/$NAME.zip")  $NAME.zip" ]] || fail "the sum of the zip is wrong"
mkdir "$TMP/app"
ditto -x -k "$TMP/$NAME.zip" "$TMP/app" || fail "the zip cannot be unpacked"
# The signature is about the app, not about the zip. A comment would be at its end.
[[ "$(tail -c 22 "$TMP/$NAME.zip" | xxd -p -c 22)" =~ ^504b0506[0-9a-f]{32}0000$ ]] || fail "the zip has a comment"
[[ "$(ls -A "$TMP/app")" == Millryte.app ]] || fail "the zip has something else than Millryte.app"
APP="$TMP/app/Millryte.app"; FROM="$APP/Contents/Resources/built-from.json"

# What is inside the app counts. A file beside it can be another one.
cmp -s "$FROM" "$TMP/$NAME.built-from.json" || fail "the app says something else than the file beside it"
[[ "$(field "$FROM" commit)" == "$COMMIT" ]] || fail "it was built from $(field "$FROM" commit), and here is $COMMIT"
for SAYS in "$(field "$FROM" version)" "$(field "$APP/Contents/Info.plist" CFBundleShortVersionString)"; do
  [[ "v$SAYS" == "$TAG" ]] || fail "it says that it is $SAYS, and the tag is $TAG"
done
same_tools "$LIST" "$FROM"
WHY="$(not_for_others "$FROM")" || exit 64
[[ -z "$WHY" ]] || fail "$WHY"
codesign --verify --deep --strict -R="$OURS" "$APP" 2>/dev/null || fail "it is not whole, or not signed by Deverge"
xcrun stapler validate "$APP" >/dev/null 2>&1 && codesign --verify -R=notarized "$APP" 2>/dev/null || fail "Apple has not checked it"

OUT="$(gh release list -R "$REPO" --exclude-drafts --limit 1000 --json tagName --jq '.[].tagName')" || fail "GitHub does not say which versions are out"
[[ "$(printf '%s\n' "$OUT" "$TAG" | sort -V | tail -n 1)" == "$TAG" ]] || fail "a newer version than $TAG is out"
# Somebody can have written into the draft what is not for everybody.
TEXT="$(gh api -X POST "repos/$REPO/releases/generate-notes" -f tag_name="$TAG" --jq .body)" && [[ -n "$TEXT" ]] || fail "GitHub does not write a text for $TAG"

[[ "$(draft)" == "$IS" ]] || fail "the draft changed while it was checked"
# The latest one, and no "pre-release": the app does not look at those.
gh release edit "$TAG" -R "$REPO" --verify-tag --title "Millryte $TAG" --notes "$TEXT" --prerelease=false --latest --draft=false
