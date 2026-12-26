#!/usr/bin/env bash
# Check scripts/waits.pl in small repositories of its own: scripts/check-waits.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
DIR="$(new_folder)" || exit 1; trap 'rm -rf "${DIR:?}"' EXIT
export GIT_CONFIG_GLOBAL="$DIR/gitconfig"
printf '[user]\n name = Test\n email = test@example.com\n[commit]\n gpgsign = false\n[init]\n defaultBranch = main\n' > "$GIT_CONFIG_GLOBAL"
BAD=0
that() { if "${@:2}"; then echo "ok    $1"; else echo "FAIL  $1"; sed 's/^/        /' "$DIR/said"; BAD=1; fi; }
commit() { git -C "$1" add -A && git -C "$1" commit -q --allow-empty -m x; }
head_of() { git -C "$1" rev-parse HEAD; }

# A tool, and a repository like Millryte's that names one of its commits.
T="$DIR/tool" M="$DIR/app"
mkdir -p "$T/.github" "$T/src"; git init -q "$T"
printf 'src/confirm.rs\nCargo.toml\n' > "$T/.github/waits.txt"; echo 1 > "$T/src/confirm.rs"; echo 1 > "$T/src/look.rs"
printf '[package]\nname = "tool"\nversion = "1.0.0"\n' > "$T/Cargo.toml"; commit "$T"
tools() { echo "{ \"tools\": [ { \"name\": \"tool\", \"version\": \"$2\", \"commit\": \"$1\", \"repository\": \"${3:-$T}\" } ] }" > "$M/resources/tools.json"; }
mkdir -p "$M/.github" "$M/resources" "$M/src/update"; git init -q "$M"
cp "$ROOT/.github/waits.txt" "$M/.github/"
echo 1 > "$M/src/links.rs"; echo 1 > "$M/src/links.rs.md"; echo 1 > "$M/src/words.rs"; echo 1 > "$M/src/update/a.rs"
printf '[package]\nname = "app"\nversion = "1.0.0"\nedition = "2021"\n\n[dependencies.serde]\nversion = "1"\n' > "$M/Cargo.toml"
printf 'version = 4\n\n[[package]]\nname = "app"\nversion = "1.0.0"\n\n[[package]]\nname = "serde"\nversion = "1.0.1"\nsource = "registry"\n' > "$M/Cargo.lock"
tools "$(head_of "$T")" 1.0.0; commit "$M"; WAS="$(head_of "$M")"

run() { commit "$M"; (cd "$M" && perl "$ROOT/scripts/waits.pl" "$WAS" HEAD) > "$DIR/said" 2>&1; CODE=$?; git -C "$M" reset -q --hard "$WAS"; }
waits() { run; [[ $CODE == 10 ]] && grep -qF -- "$1" "$DIR/said"; }
goes() { run; [[ $CODE == 0 ]] && grep -q "^None of the files" "$DIR/said"; }

echo 2 > "$M/src/words.rs"; that "a file that is not on the list does not wait" goes
echo 2 > "$M/src/links.rs.md"; that "nor one whose name only begins like one" goes
echo 2 > "$M/src/links.rs"; that "one on the list waits" waits "  src/links.rs"
rm "$M/src/links.rs"; that "also if it is gone" waits "  src/links.rs"
mv "$M/src/links.rs" "$M/src/other.rs"; that "or has another name" waits "  src/links.rs"
chmod +x "$M/src/links.rs"; that "or can be run now" waits "  src/links.rs"
echo 1 > "$M/src/update/new.rs"; that "a new file in a listed folder waits" waits "  src/update/new.rs"
echo "# x" >> "$M/.github/waits.txt"; that "the list itself waits" waits "  .github/waits.txt"
sed -i.x -e '/links.rs/d' "$M/.github/waits.txt"; rm "$M/.github/waits.txt.x"; echo 2 > "$M/src/links.rs"
that "a file that is taken off the list still waits" waits "  src/links.rs"
rm "$M/.github/waits.txt"; echo 2 > "$M/src/links.rs"; that "also if the whole list is gone" waits "  src/links.rs"
echo 1 > "$M/src/tool rs"; echo 1 > "$M/src/update/ä b.rs"; that "names with other letters and spaces are found" waits "src/update/ä b.rs"
echo stable > "$M/rust-toolchain"; that "a second file that names a Rust, which would win over rust-toolchain.toml, waits" waits "  rust-toolchain"
mkdir -p "$M/a"; echo stable > "$M/a/rust-toolchain"; that "in any folder" waits "  a/rust-toolchain"

rules() { git -C "$M" reset -q --hard "$WAS"; printf '%s\n' "$@" > "$M/.github/waits.txt"; commit "$M"; BEFORE="$WAS" WAS="$(head_of "$M")"; }
rules '*/build.rs' '*/.cargo/' 'web/' '!web/app/' 'web/app/sign.ts'
echo 1 > "$M/build.rs"; that "a name in any folder: at the top" waits "  build.rs"
mkdir -p "$M/a"; echo 1 > "$M/a/build.rs"; that "and further down" waits "  a/build.rs"
mkdir -p "$M/a"; echo 1 > "$M/a/rebuild.rs"; that "but not one that only ends like it" goes
mkdir -p "$M/a/.cargo"; echo 1 > "$M/a/.cargo/config.toml"; that "also a folder" waits "  a/.cargo/config.toml"
mkdir -p "$M/web"; echo 1 > "$M/web/new.ts"; that "a new file beside a folder that is taken out waits" waits "  web/new.ts"
mkdir -p "$M/web/app"; echo 1 > "$M/web/app/look.ts"; that "one inside it does not" goes
mkdir -p "$M/web/app"; echo 1 > "$M/web/app/sign.ts"; that "unless it is named again" waits "  web/app/sign.ts"
# What a Mac takes for the same name.
echo 1 > "$M/Build.rs"; that "a name in other case waits" waits "  Build.rs"
echo 1 > "$M/build.r"$'\xc5\xbf'; that "and one with a letter that counts as the same" waits "  build.r"
mkdir -p "$M/.Cargo"; echo 1 > "$M/.Cargo/config.toml"; that "a folder, too" waits "  .Cargo/config.toml"
ln -s elsewhere "$M/.cargo"; that "a link in place of a folder waits" waits "  .cargo"
echo 1 > "$M/.cargoes"; that "but not a longer name" goes
mkdir -p "$M/Web/app"; echo 1 > "$M/Web/app/look.ts"; that "what is taken out has to have the very name" waits "  Web/app/look.ts"
mkdir -p "$M/web"; ln -s ../src "$M/web/app"; that "and has to be a folder" waits "  web/app"
WAS="$BEFORE"; git -C "$M" reset -q --hard "$WAS"

# A slip in the list.
slip() { git -C "$M" reset -q --hard "$WAS"; printf '%b\n' "$1" >> "$M/.github/waits.txt"; }
slip " src/words.rs"; that "a space before a line is said" waits "white space at an end of the line \"src/words.rs\""
slip "src/words.rs "; that "and after it" waits "white space at an end of the line \"src/words.rs\""
slip "src/words.rs\\r"; that "and the line end of Windows" waits "white space at an end of the line \"src/words.rs\""
slip "src/update"; that "and a folder without its slash" waits "src/update is a folder"

# The list on main has a line that was not there when the branch began.
echo "src/words.rs" >> "$M/.github/waits.txt"; commit "$M"
git -C "$M" update-ref refs/remotes/origin/main HEAD; git -C "$M" reset -q --hard "$WAS"
echo 2 > "$M/src/words.rs"; that "the list on main counts as well" waits "  src/words.rs"
git -C "$M" update-ref -d refs/remotes/origin/main

change() { sed -i.x -e "$2" "$M/$1"; rm "$M/$1.x"; }
change Cargo.toml 's/"1.0.0"/"1.1.0"/'; change Cargo.lock 's/"1.0.0"/"1.1.0"/'; that "the program's own version does not wait" goes
change Cargo.toml 's/"1"/"2"/'; that "the version of a library does" waits "  Cargo.toml"
change Cargo.lock 's/"1.0.1"/"1.0.2"/'; that "also in the lock file" waits "  Cargo.lock"
change Cargo.toml 's/2021/2024/'; that "and anything else beside the version" waits "  Cargo.toml"

OLD="$(head_of "$T")"
echo 2 > "$T/src/look.rs"; sed -i.x -e 's/1.0.0/1.1.0/' "$T/Cargo.toml"; rm "$T/Cargo.toml.x"; commit "$T"
tools "$(head_of "$T")" 1.1.0; that "a tool whose listed files are the same does not wait" goes
echo 2 > "$T/src/confirm.rs"; commit "$T"
tools "$(head_of "$T")" 1.1.0; that "one with a listed file that changed waits" waits "  tool: src/confirm.rs"
tools "$(head_of "$T")" 1.1.0 "$DIR/nowhere"; that "one that comes from somewhere else waits" waits "where tool comes from"
git -C "$T" checkout -q -b list "$OLD"; echo "src/look.rs" >> "$T/.github/waits.txt"; commit "$T"
tools "$(head_of "$T")" 1.0.0; that "a list waits if it changes, also if it does not name itself" waits "  tool: .github/waits.txt"
git -C "$T" checkout -q -b slips "$OLD"; echo "src/confrim.rs" >> "$T/.github/waits.txt"; commit "$T"
tools "$(head_of "$T")" 1.0.0; that "a name that is not there is said for a tool" waits "  tool: .github/waits.txt: there is no src/confrim.rs"
git -C "$T" checkout -q -b aside "$OLD"; echo 9 > "$T/src/look.rs"; commit "$T"; ASIDE="$(head_of "$T")"
git -C "$T" checkout -q main; tools "$ASIDE" 1.0.0; commit "$M"; KEPT="$WAS" WAS="$(head_of "$M")"
tools "$(head_of "$T")" 1.1.0; that "a commit that does not follow from the old one waits" waits "does not follow from the old one"
WAS="$KEPT"; git -C "$M" reset -q --hard "$WAS"
tools main 1.1.0; that "a branch in place of a commit waits" waits "no full commit"
echo '{' > "$M/resources/tools.json"; that "a list of tools that cannot be read waits" waits "cannot be read"
echo '{ "tools": [] }' > "$M/resources/tools.json"; that "a tool that is gone waits" waits "tool is gone"
git -C "$T" checkout -q -b bare "$OLD"; git -C "$T" rm -q --cached .github/waits.txt; rm "$T/.github/waits.txt"; commit "$T"; ONE="$(head_of "$T")"
echo 3 > "$T/src/look.rs"; commit "$T"; TWO="$(head_of "$T")"
tools "$ONE" 1.0.0; commit "$M"; WAS="$(head_of "$M")"
tools "$TWO" 1.0.1; that "a tool without a list always waits" waits "which has no list of its own yet"
tools "$ONE" 1.0.0 "$DIR/nowhere"; commit "$M"; WAS="$(head_of "$M")"
tools "$TWO" 1.0.1 "$DIR/nowhere"; that "and one whose changes cannot be seen" waits "cannot be seen from here"
(cd "$M" && perl "$ROOT/scripts/waits.pl" nothing HEAD) > "$DIR/said" 2>&1; CODE=$?
that "a commit that is not there is no yes" test "$CODE" != 0 -a "$CODE" != 10

# The real list: a name that does not exist would let its file through. One for any folder can be there for later.
MISSING="$(grep -v '^#' "$ROOT/.github/waits.txt" | grep . | grep -v '^\*/' | while IFS= read -r F; do
  F="${F#!}"; IS="$(git -C "$ROOT" ls-files -- ":(literal)$F")"
  if [[ "$F" == */ ]]; then [[ -n "$IS" ]]; else [[ "$IS" == "$F" ]]; fi || echo "$F"
done)"
echo "$MISSING" > "$DIR/said"; that "everything on Millryte's own list is there" test -z "$MISSING"
exit $BAD
