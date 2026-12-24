#!/usr/bin/env bash
# Check the scripts that make a release, with small made-up tools in repositories of its own: scripts/check-release.sh
# It breaks each rule once and looks whether that stops it. It writes only to a folder of its own and never opens the app.
#
# Needs Node and pnpm (PNPM=<version>, 10.17.1 if not given) and fetches nothing else but Millryte's own libraries.
# SIGN_ID=<fingerprint of the company's certificate> also checks the packing. Without it that part is left out, and says so.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
DIR="$(cd "$(mktemp -d)" && pwd -P)"; trap 'rm -rf "$DIR"' EXIT
export SIGN_ID="${SIGN_ID:--}" TMPDIR="$DIR/tmp" GIT_CONFIG_GLOBAL="$DIR/gitconfig"
mkdir "$TMPDIR"
printf '[user]\n name = Test\n email = test@example.com\n[commit]\n gpgsign = false\n[init]\n defaultBranch = main\n' > "$GIT_CONFIG_GLOBAL"
PNPM="${PNPM:-10.17.1}" NODE="$(node --version)"; NODE="${NODE#v}"
RUST="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
BAD=0
that() { if "${@:2}"; then echo "ok    $1"; else echo "FAIL  $1"; tail -5 "$DIR/said" | sed 's/^/        /'; BAD=1; fi; }
# Folders of the scripts. pnpm keeps something of its own there, too.
left() { find "$TMPDIR" -maxdepth 1 -name "millryte.*"; }
commit() { git -C "$1" add -A && git -C "$1" commit -q --allow-empty -m "$2"; }

# ---- Made-up tools. Each says its version; those with a dashboard have it inside.
R="$DIR/repos"
tool() { # <name> <version> [web]
  local at="$R/$1"; mkdir -p "$at/src"; git init -q "$at"
  printf '[package]\nname = "%s"\nversion = "%s"\nedition = "2021"\nlicense = "Apache-2.0"\n' "$1" "$2" > "$at/Cargo.toml"
  cp "$ROOT/LICENSE" "$at/"
  printf 'version = 4\n\n[[package]]\nname = "%s"\nversion = "%s"\n' "$1" "$2" > "$at/Cargo.lock"
  { echo '#[cfg(from_outside)] compile_error!("a setting from outside got in");'
    echo '#[cfg(debug_assertions)] compile_error!("the settings of a release are not the usual ones");'
    [[ -z "${3:-}" ]] || echo 'const PAGE: &[u8] = include_bytes!("../web/.output/public/index.html");'
    echo 'fn main() { if std::env::args().nth(1).as_deref() == Some("--version") { println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")); }'
    [[ -z "${3:-}" ]] || echo 'else { use std::io::Write; std::io::stdout().write_all(std::hint::black_box(PAGE)).unwrap(); }'
    echo '}'; } > "$at/src/main.rs"
  if [[ -n "${3:-}" ]]; then
    # A package whose install script leaves a file, to see whether it was run.
    mkdir -p "$at/web/nosy"
    printf '{ "name": "nosy", "version": "1.0.0", "license": "MIT", "author": "Nosy Parker <nosy@example.com>", "scripts": { "postinstall": "touch \\"$INIT_CWD/nosy-ran\\"" } }' > "$at/web/nosy/package.json"
    cat > "$at/web/package.json" <<'P'
{ "name": "page", "private": true, "scripts": { "generate": "node make.mjs" }, "dependencies": { "nosy": "file:./nosy" } }
P
    echo 'import fs from "fs"; fs.mkdirSync(".output/public", { recursive: true });
fs.writeFileSync(".output/public/index.html", "<p>the page, nosy: " + fs.existsSync("nosy-ran") + "</p>");
// As scripts/pages-of.mjs does in a dashboard of Nuxt.
fs.writeFileSync(process.env.MILLRYTE_PACKAGES, JSON.stringify({ packages: [fs.realpathSync("node_modules/nosy")], unknown: [], packed: [] }))' > "$at/web/make.mjs"
    printf 'node_modules\n.output\n' > "$at/web/.gitignore"
    (cd "$at/web" && COREPACK_HOME="${COREPACK_HOME:-$HOME/.cache/node/corepack}" corepack "pnpm@$PNPM" install --lockfile-only) \
      > "$DIR/said" 2>&1 || { cat "$DIR/said"; exit 1; }
  fi
  commit "$at" first
}
tool drafting-desk 1.2.3 web; tool review-desk 2.0.0 web; tool floor 3.0.0; tool rulebook 4.0.0
head_of() { git -C "$R/$1" rev-parse HEAD; }

# The list, with one thing changed: <tool> <key> <value>. An empty value takes the key out.
list() {
  local t web; echo '{ "tools": ['; local comma=""
  for t in drafting-desk review-desk floor rulebook; do
    local version commit; version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$R/$t/Cargo.toml")"; commit="$(head_of $t)"
    web=""; [[ ! -d "$R/$t/web" ]] || web=", \"web\": { \"node\": \"$NODE\", \"pnpm\": \"$PNPM\" }"
    if [[ "${1:-}" == "$t" ]]; then
      case "$2" in version) version="$3" ;; commit) commit="$3" ;; web) web="$3" ;; esac
    fi
    echo "$comma{ \"name\": \"$t\", \"version\": \"$version\", \"commit\": \"$commit\", \"repository\": \"$R/$t\"$web }"; comma=,
  done
  echo '] }'
}
build() { # <list> [<version of Rust>]
  rm -rf "$DIR/work" "$DIR/out"; mkdir "$DIR/work" "$DIR/out"
  "$ROOT/scripts/build-tools.sh" "$1" "${2:-$RUST}" "$DIR/work" "$DIR/out" > "$DIR/said" 2>&1
}
stops() { # <words of the reason> <tool> <key> <value>
  list "${@:2}" > "$DIR/list.json"
  ! build "$DIR/list.json" && grep -qF -- "$1" "$DIR/said" && [[ ! -e "$DIR/out/built-from.json" ]]
}
page() { "$DIR/out/drafting-desk" page; }

list > "$DIR/list.json"
that "the listed tools are built" build "$DIR/list.json"
that "with the dashboard, and no install script of a package was run" eval '[[ "$(page)" == "<p>the page, nosy: false</p>" ]]'
that "and it is written down what they were built from" eval '
  [[ "$(plutil -extract 0.commit raw "$DIR/out/built-from.json")" == "$(head_of drafting-desk)" &&
     "$(plutil -extract 0.pnpm raw "$DIR/out/built-from.json")" == "$PNPM" &&
     "$(plutil -extract 0.pnpm_lock raw "$DIR/out/built-from.json")" == "$(shasum -a 256 < "$R/drafting-desk/web/pnpm-lock.yaml" | cut -d" " -f1)" ]]'
mkdir "$DIR/cargo"; printf '[build]\nrustflags = ["--cfg", "from_outside"]\n[profile.release]\ndebug-assertions = true\n' > "$DIR/cargo/config.toml"
that "settings of this Mac do not get in" eval '
  RUSTFLAGS="--cfg from_outside" CARGO_PROFILE_RELEASE_PANIC=abort CARGO_HOME="$DIR/cargo" build "$DIR/list.json"'
mkdir "$DIR/.cargo"
for SETTINGS in config config.toml; do
  cp "$DIR/cargo/config.toml" "$DIR/.cargo/$SETTINGS"
  that "and in a folder above, a $SETTINGS stops it" eval '! build "$DIR/list.json" && grep -qF "would use the settings in $DIR/.cargo/$SETTINGS. " "$DIR/said"'
  rm "$DIR/.cargo/$SETTINGS"
done
git clone -q "$R/floor" "$DIR/other"
that "a repository that the environment names is not touched" eval '
  GIT_DIR="$DIR/other/.git" GIT_INDEX_FILE="$DIR/other/.git/index" build "$DIR/list.json" &&
  [[ "$(git -C "$DIR/other" symbolic-ref HEAD)" == refs/heads/main && "$(git -C "$DIR/other" rev-parse HEAD)" == "$(head_of floor)" &&
     -z "$(git -C "$DIR/other" status --porcelain)" ]]'

that "a short commit stops it" stops "not a whole commit" floor commit "$(head_of floor | cut -c1-12)"
that "a branch stops it" stops "not a whole commit" floor commit main
that "a commit that is not there stops it" stops "is not on the main branch" floor commit 0123456789012345678901234567890123456789
git -C "$R/floor" switch -q -c proposal; echo '// not agreed' >> "$R/floor/src/main.rs"; commit "$R/floor" proposal
PROPOSAL="$(head_of floor)"; git -C "$R/floor" switch -q main
that "a commit that was not merged stops it" stops "is not on the main branch" floor commit "$PROPOSAL"
that "a program with another version stops it" stops "says its version is 3.0.0, and the list says 3.0.1" floor version 3.0.1
that "another Node stops it" stops "Node 1.2.3 is not installed" review-desk web ', "web": { "node": "1.2.3", "pnpm": "10.17.1" }'
that "a pnpm that is not here stops it" stops "pnpm 10.0.0 is not here" review-desk web ", \"web\": { \"node\": \"$NODE\", \"pnpm\": \"10.0.0\" }"
that "a pnpm that runs every install script stops it" stops "every package" review-desk web ", \"web\": { \"node\": \"$NODE\", \"pnpm\": \"9.15.9\" }"
that "no version of pnpm stops it" stops "needs a version of Node and of pnpm" review-desk web ", \"web\": { \"node\": \"$NODE\" }"
that "a dashboard that the list does not know stops it" stops "the list does not say so" review-desk web ""
list > "$DIR/list.json"
that "another Rust stops it" eval '! build "$DIR/list.json" 1.2.3 && grep -q "Rust 1.2.3 is not installed" "$DIR/said"'

change() { # <tool> <file> <command that changes it>. Undone by `undo`.
  WAS="$(head_of "$1")" AT="$1"; (cd "$R/$1" && eval "$3" "$2"); commit "$R/$1" change
}
undo() { git -C "$R/$AT" reset -q --hard "$WAS"; }
change floor Cargo.toml "printf '\n[profile.release]\npanic = \"abort\"\n' >>"
that "panic = \"abort\" stops it" stops 'with panic = "abort"'; undo
mkdir "$R/floor/.cargo"; change floor .cargo/config.toml "printf '[profile.release]\npanic = \"abort\"\n' >"
that "also if it comes from another file" stops 'with panic = "abort"'; undo
change review-desk web/make.mjs "echo '' >"
that "a dashboard that was not made stops it" stops "there is no dashboard after building it"; undo
change review-desk src/main.rs "sed -i '' -e 's/include_bytes.*;/b\"none\";/'"
that "a dashboard that is not in the program stops it" stops "its dashboard is not in the program"; undo
change review-desk web/package.json "sed -i '' -e 's/\"nosy\": \"file/\"other\": \"file/'"
that "a lock file of the dashboard that does not fit stops it" stops "its dashboard cannot be built"; undo
change floor Cargo.lock "sed -i '' -e 's/3.0.0/2.9.9/'"
that "and so does one of cargo" stops "floor cannot be built"; undo
change drafting-desk web/package.json "sed -i '' -e 's/\"private\"/\"pnpm\": { \"onlyBuiltDependencies\": [\"nosy\"] }, \"private\"/'"
list > "$DIR/list.json"
# So that the check above can fail.
[[ "$PNPM" != 10.* ]] || that "the install script of a package that the tool allows is run" eval 'build "$DIR/list.json"; [[ "$(page)" == *"nosy: true"* ]]'; undo

# ---- The licences.
NOTES="$DIR/notes"; mkdir "$NOTES"
notices() { /usr/bin/perl "$ROOT/scripts/notices.pl" "$DIR/out/inside" "$(rust_folder "$RUST")/../share/doc/rust/COPYRIGHT-library.html" "$NOTES" > "$DIR/said" 2>&1; }
# Said both to the scripts and on the page.
says() { notices && grep -qF -- "$1" "$DIR/said" && grep -qF -- "$1" "$NOTES/Licences.html" && grep -q "may not be given to others" "$NOTES/Licences.html"; }
fine() { notices && [[ "$(cat "$DIR/said")" == "[]" ]] && ! grep -q "may not be given" "$NOTES/Licences.html"; }
with() { list > "$DIR/list.json"; build "$DIR/list.json" && "$@"; }
that "with every licence there, nothing speaks against giving it to others" with fine
that "the page names what is in a dashboard, with its text and its author" eval '
  grep -q "<td>nosy<td>1.0.0<td>MIT<td>Drafting Desk, Review Desk<td><a" "$NOTES/Licences.html" && grep -q "^Copyright (c) Nosy Parker$" "$NOTES/Licences.html"'
that "and Rust has its own page" test -s "$NOTES/Licences-Rust.html"
change floor Cargo.toml "sed -i '' -e 's/Apache-2.0/UNLICENSED/'"
that "a tool without a licence is built, and it is said" with says "floor has no licence yet"; undo
change floor LICENSE "rm"
that "also if only its text is missing" with says "floor has no licence yet"; undo
nosy() { change review-desk web/nosy/package.json "sed -i '' -e 's/\"MIT\"/\"$1\"/'"; }
nosy EPL-2.0; that "a licence that nobody has decided on is said" with says "nosy 1.0.0 has a licence that nobody has decided on yet: EPL-2.0"; undo
nosy "MIT AND GPL-3.0-only"; that "also as a part of one" with says "decided on yet: MIT AND GPL-3.0-only"; undo
nosy "(GPL-3.0-only OR MIT)"; that "but not if we can choose another" with fine; undo
nosy ISC; that "a missing text is said" with says "nosy 1.0.0 comes without the text of its licence: ISC"; undo
change review-desk web/make.mjs "sed -i '' -e '/MILLRYTE_PACKAGES/d'"
that "and a dashboard that does not say what is in it" with says "nobody knows which libraries are in the dashboard of review-desk"; undo
# elkjs, which was decided on. Its licence asks us to say where the source is.
elk() { # <the rest of its package.json>
  mkdir -p "$DIR/elk"; echo "Eclipse Public License - v 2.0. 3. REQUIREMENTS" > "$DIR/elk/LICENSE.md"
  echo "{ \"name\": \"elkjs\", \"version\": \"9.9.9\", \"license\": \"EPL-2.0\"$1 }" > "$DIR/elk/package.json"
  echo "{ \"packages\": [\"$DIR/elk\"], \"unknown\": [], \"packed\": [] }" > "$DIR/out/inside/review-desk.packages"
}
elk ', "repository": { "url": "git+https://github.com/kieler/elkjs.git" }'
that "elkjs may stay, and the page says where its source is" eval 'fine && grep -q "source code is available .* <a href=\"https://github.com/kieler/elkjs\">" "$NOTES/Licences.html"'
elk ""; that "but not if nobody knows where" says "elkjs 9.9.9 does not say where its source is"
# A package with one file: a name alone makes no licence text.
MIT="$(sed 's/<who>/Real Name/' "$ROOT/resources/MIT.txt")"
one() { # <licence> <file> <text> [<packed into it, as JSON>]
  rm -rf "$DIR/one"; mkdir "$DIR/one"; echo "{ \"name\": \"one\", \"version\": \"1.0.0\", \"license\": \"$1\" }" > "$DIR/one/package.json"
  [[ -z "$2" ]] || echo "$3" > "$DIR/one/$2"
  echo "{ \"packages\": [\"$DIR/one\"], \"unknown\": [], \"packed\": [${4:-}] }" > "$DIR/out/inside/review-desk.packages"
}
row() { grep -q "<td>one<td>1.0.0<td>$1<td>Review Desk" "$NOTES/Licences.html"; }
one "MIT OR Apache-2.0" LICENSE-APACHE "$(cat "$ROOT/LICENSE")"; that "of two licences, the one whose text is there" eval 'fine && row Apache-2.0'
one MIT LICENSE "$(cat "$ROOT/LICENSE")"; that "the text of another licence is none" says "without the text of its licence: MIT"
one Apache-2.0 LICENSE "See https://www.apache.org/licenses/LICENSE-2.0"; that "nor is a link to it" says "without the text of its licence: Apache-2.0"
one "MIT AND ISC" LICENSE "$MIT"; that "of two that both count, each has to be there" says "without the text of its licence: ISC"
one MIT MIT-LICENSE.txt "$MIT"; that "a text is found under another name" eval 'fine && grep -q "^Copyright (c) Real Name$" "$NOTES/Licences.html"'
one MIT NOTICE "Something to know"; that "a notice is shown, and is not the licence" eval '
  fine && grep -q "Something to know" "$NOTES/Licences.html" && grep -q "^Copyright (c) the authors of one$" "$NOTES/Licences.html"'
one MIT THIRD_PARTY_NOTICES "From somebody else"; that "also one about others" eval 'fine && grep -q "From somebody else" "$NOTES/Licences.html"'
for L in "MIT AND (ISC" "MIT AND" "()" "MIT OR" "MIT MIT" "MIT WITH x" "(MIT"; do one "$L" LICENSE "$MIT"; that "\"$L\" is not taken for a licence" says "decided on yet: $L"; done
one "MIT AND (ISC OR GPL-3.0-only)" LICENSE "$MIT for any purpose with or without fee is hereby granted"; that "but one with brackets is read" eval 'fine && row "MIT and ISC"'
# What is packed into a package.
one MIT LICENSE "$MIT" '{ "name": "langium", "version": "4.4.0" }'; that "a library packed into another is on the page, with its text" eval '
  fine && grep -q "<td>langium<td>4.4.0<td>MIT<td>Review Desk<td><a" "$NOTES/Licences.html" && grep -q "TypeFox" "$NOTES/Licences.html"'
one MIT LICENSE "$MIT" '{ "name": "langium", "version": "99.0.0" }'; that "another version of it is not known" says "langium@99.0.0 is packed into a library"
one MIT LICENSE "$MIT" '{ "name": "one", "version": "1.0.0" }'; that "one that is there anyway is not named twice" fine
mkdir -p "$DIR/web/node_modules/pack/dist"; echo '{ "name": "pack" }' > "$DIR/web/node_modules/pack/package.json"
echo '{ "sources": ["../src/a.ts", null, "../../../node_modules/.pnpm/@in+side@1.2.3_x@9/node_modules/@in/side/i.js", "../node_modules/plain/i.js"] }' > "$DIR/web/node_modules/pack/dist/a.js.map"
echo '{ "sources": ["../node_modules/not-in-the-page/i.js"] }' > "$DIR/web/node_modules/pack/dist/b.js.map"
cat > "$DIR/pages.mjs" <<'P'
const [, , module, rootDir] = process.argv
const c = { plugins: [] }
;(await import(module)).default({}, { options: { rootDir }, hook: (_name, f) => f(c, { isClient: true }) })
const at = f => `${rootDir}/node_modules/pack/dist/${f}`
c.plugins[0].generateBundle.call({ getModuleIds: () => [] }, {}, { x: { type: 'chunk', modules: { [at('a.js')]: { renderedLength: 1 }, [at('b.js')]: { renderedLength: 0 } } } })
P
that "the source map of a file in the page says what is packed into it" eval '
  MILLRYTE_PACKAGES="$DIR/said" node "$DIR/pages.mjs" "$ROOT/scripts/pages-of.mjs" "$DIR/web" &&
  [[ "$(cat "$DIR/said")" == "{\"packages\":[\"$DIR/web/node_modules/pack\"],\"unknown\":[],\"packed\":[{\"name\":\"@in/side\",\"version\":\"1.2.3\"},{\"name\":\"plain\",\"version\":\"\"}]}" ]]'
# A library that somebody copied into the repository of a tool.
copied() { # <licence> [<text>]
  change floor Cargo.toml "sed -i '' -e '\$a\\
[dependencies]\\
copied = { path = \"vendor/copied\" }' "
  mkdir -p "$R/floor/vendor/copied/src"; touch "$R/floor/vendor/copied/src/lib.rs"; [[ -z "${2:-}" ]] || echo "$2" > "$R/floor/vendor/copied/LICENSE"
  printf '[package]\nname = "copied"\nversion = "7.0.0"\nlicense = "%s"\n' "$1" > "$R/floor/vendor/copied/Cargo.toml"
  printf 'version = 4\n\n[[package]]\nname = "copied"\nversion = "7.0.0"\n\n[[package]]\nname = "floor"\nversion = "3.0.0"\ndependencies = [\n "copied",\n]\n' > "$R/floor/Cargo.lock"
  commit "$R/floor" copied
}
copied GPL-3.0-only; that "a copied library counts" with says "copied 7.0.0 has a licence that nobody has decided on yet: GPL-3.0-only"; undo
copied MIT "$MIT"; that "one that fits is on the page" eval 'with fine && grep -q "<td>copied<td>7.0.0<td>MIT<td>The Floor" "$NOTES/Licences.html"'; undo
copied Apache-2.0 "Copyright Real Name. $(cat "$ROOT/LICENSE")"; that "also under the licence of the tool, if it has a text of its own" eval 'with fine && grep -q "<td>copied<td>7.0.0" "$NOTES/Licences.html"'; undo
copied Apache-2.0; that "a part of the tool itself is no library" eval 'with fine && ! grep -q "<td>copied<td>" "$NOTES/Licences.html"'; undo
with fine; rm "$DIR/out/inside/floor.tree"; that "a list that is not there is no empty one" eval '! notices'

mkdir "$DIR/traces"; echo "nothing" > "$DIR/traces/a"
that "a file with nothing of this Mac in it is fine" eval '(no_traces "$DIR/traces") 2>"$DIR/said"'
printf 'x\0%s/y' "$HOME" > "$DIR/traces/b"
that "a path of this Mac is found" eval '! (no_traces "$DIR/traces") 2>"$DIR/said" && grep -q "these files name" "$DIR/said"'
# GitHub's user is called "runner", and there only the folder is looked for.
if [[ "$(id -un)" != runner ]]; then
  printf 'x\0by %s\0' "$(id -un)" > "$DIR/traces/b"
  that "and so is the name of its user alone" eval '! (no_traces "$DIR/traces") 2>"$DIR/said" && grep -q "these files name" "$DIR/said"'
fi
rm "$DIR/traces/b"; mkdir -p "$DIR/traces/$HOME"
that "also in the name of a file" eval '! (no_traces "$DIR/traces") 2>"$DIR/said" && grep -q "the names of these files" "$DIR/said"'
rm -r "$DIR/traces"; mkdir "$DIR/traces"; echo "nothing" > "$DIR/traces/a"; chmod 0 "$DIR/traces/a"
that "a file that cannot be read stops it" eval '! (no_traces "$DIR/traces") 2>"$DIR/said" && grep -q "cannot be searched" "$DIR/said"'

# ---- Apple's check, with stand-ins for Apple's programs: nothing is uploaded.
mkdir "$DIR/apple" "$DIR/some" "$DIR/some/Millryte.app"
cat > "$DIR/apple/xcrun" <<'P'
#!/bin/sh
echo "$1 $2" >> "$ASKED"
case "$1 $2" in
  "notarytool submit") [ -z "$STATUS" ] || echo "{ \"id\": \"abc\", \"status\": \"$STATUS\" }"; exit "${SUBMIT:-0}" ;;
  "notarytool log") echo "what Apple found" ;;
  "stapler staple") exit "${STAPLE:-0}" ;;
  "stapler validate") exit "${VALIDATE:-0}" ;;
esac
P
printf '#!/bin/sh\necho spctl >> "$ASKED"; exit "${SPCTL:-0}"\n' > "$DIR/apple/spctl"; chmod +x "$DIR"/apple/*
export ASKED="$DIR/asked"
apple() { : > "$ASKED"; env "$@" PATH="$DIR/apple:$PATH" "$ROOT/scripts/notarize.sh" "$DIR/some/Millryte.app" me > "$DIR/said" 2>&1; }
that "Apple's yes is put into the app and looked at again" eval 'apple STATUS=Accepted &&
  [[ "$(tr "\n" "," < "$ASKED")" == "notarytool submit,stapler staple,stapler validate,spctl," ]]'
that "Apple's no stops it, also if the command ends well, and says why" eval '! apple STATUS=Invalid &&
  grep -q "did not accept it: Invalid" "$DIR/said" && grep -q "what Apple found" "$DIR/said" && ! grep -q stapler "$ASKED"'
nothing_read() { grep -q "no answer from Apple" "$DIR/said" && [[ "$(cat "$ASKED")" == "notarytool submit" ]]; }
that "no answer stops it" eval '! apple STATUS= SUBMIT=1 && nothing_read'
that "a word that Apple does not have stops it" eval '! apple STATUS=accepted && nothing_read'
# As plutil of macOS 15 does.
printf '#!/bin/sh\necho "Property List error"; exit 1\n' > "$DIR/apple/plutil"; chmod +x "$DIR/apple/plutil"
that "an error where the answer should be is not taken for one" eval '! apple STATUS= && nothing_read && ! grep -q "Property List error" "$DIR/said"'
rm "$DIR/apple/plutil"
that "an answer that does not get into the app stops it" eval '! apple STATUS=Accepted STAPLE=1 && ! apple STATUS=Accepted VALIDATE=1'
that "and so does a no from macOS" eval '! apple STATUS=Accepted SPCTL=3'

# ---- The whole app, from a copy of this repository as it is here, with the made-up tools on its list.
M="$DIR/millryte"; mkdir "$M" "$DIR/app"; git init -q "$M"
(cd "$ROOT" && git ls-files -z --cached --others --exclude-standard | xargs -0 tar cf - ) | tar xf - -C "$M"
sed -i '' -e '1,/^version/s/^version = .*/version = "0.0.8"/' "$M/Cargo.toml"
commit "$M" before
list > "$M/resources/tools.json"
sed -i '' -e '1,/^version/s/^version = .*/version = "0.0.9"/' "$M/Cargo.toml"
(cd "$M" && cargo metadata --format-version 1 >/dev/null 2>&1); commit "$M" "the version"
git clone -q --bare "$M" "$DIR/origin.git"; git -C "$M" remote add origin "$DIR/origin.git"
release() { "$M/scripts/bundle-mac.sh" --release "${1:-$DIR/app}" > "$DIR/said" 2>&1; }
no() { ! "${@:2}" && grep -qF -- "$1" "$DIR/said"; }
APP="$DIR/app/Millryte.app"

touch "$M/new"; that "a change that is not committed stops it" no "not committed" release; rm "$M/new"
git clone -q --depth 1 "file://$M" "$DIR/shallow"
that "a copy without all commits stops it" eval '! "$DIR/shallow/scripts/bundle-mac.sh" --release "$DIR/app" > "$DIR/said" 2>&1 && grep -q "all its commits" "$DIR/said"'
SIGN_ID="Developer ID Application" that "a certificate by its name stops it" no "fingerprint" release
that "a folder with tools is refused" eval '! "$M/scripts/bundle-mac.sh" --release "$DIR/out" "$DIR/app" > "$DIR/said" 2>&1 && grep -q "takes no tools" "$DIR/said"'
"$M/scripts/bundle-mac.sh" --release "$DIR/app" > "$DIR/said" 2>&1 & P=$!
for ((n = 0; n < 300; n++)); do [[ -z "$(ls "$TMPDIR"/millryte.*/build/src 2>/dev/null)" ]] || break; sleep 0.1; done
kill "$P"; wait "$P" 2>/dev/null
that "stopped half-way, it leaves nothing" eval '[[ '"$n"' -lt 300 && -z "$(left)" && ! -e "$APP" ]]'
for ((n = 0; n < 100; n++)); do [[ -n "$(left)" ]] || break; sleep 0.1; done
that "the app is built" release
that "and leaves nothing else" eval '[[ -z "$(left)" ]]'
that "it updates itself" eval '[[ "$("$APP/Contents/MacOS/Millryte" --updates-itself)" == true ]]'
that "it has no hooks for tests" eval '! LC_ALL=C grep -aq MILLRYTE_TEST "$APP/Contents/MacOS/Millryte"'
that "it says which commit it is" eval '[[ "$(plutil -extract commit raw "$APP/Contents/Resources/built-from.json")" == "$(git -C "$M" rev-parse HEAD)" ]]'
that "its table has the versions of the list" eval '[[ "$(plutil -extract tools.2.version raw "$APP/Contents/Resources/millryte.json")" == 3.0.0 ]]'
that "it has the licences of everything inside" eval '
  grep -q "<td>objc2<td>" "$APP/Contents/Resources/Licences.html" && grep -q "SQLite is inside" "$APP/Contents/Resources/Licences.html" &&
  [[ -s "$APP/Contents/Resources/Licences-Rust.html" && -s "$APP/Contents/Resources/NOTICE" && -s "$APP/Contents/Resources/LICENSE" ]]'
that "and may be given to others" eval '[[ "$(plutil -extract not_for_others raw "$APP/Contents/Resources/built-from.json")" == 0 ]]'
that "a finished app is not replaced" no "is not replaced" release

if [[ "$SIGN_ID" == - ]]; then
  mkdir "$DIR/files"
  that "an app without the certificate is not packed" eval '! NOT_NOTARIZED=1 "$M/scripts/pack-release.sh" "$APP" "$DIR/files" > "$DIR/said" 2>&1 && grep -q "not signed by Deverge" "$DIR/said"'
  echo "      not checked: the rest of the packing. It needs the certificate: SIGN_ID"
  exit $BAD
fi

# ---- Packing.
F="$DIR/files"; mkdir "$F"; Z="Millryte-v0.0.9-macos-not-notarized"
pack() { NOT_NOTARIZED="${REAL_ONE:-1}" "$M/scripts/pack-release.sh" "${1:-$APP}" "$F" > "$DIR/said" 2>&1; }
refused() { no "$1" pack "${2:-$APP}" && [[ -z "$(ls -A "$F")" ]]; }
sign() { codesign --force --options runtime --timestamp=none --sign "$SIGN_ID" "$1" 2>/dev/null; }
# A copy with something changed, and signed again as if we had made it.
forged() { rm -rf "$DIR/forged"; mkdir "$DIR/forged"; ditto "$APP" "$DIR/forged/Millryte.app"; G="$DIR/forged/Millryte.app"; J="$G/Contents/Resources/built-from.json"; }

REAL_ONE=0 that "an app that Apple has not checked is not packed" refused "Apple has not checked it"
forged; echo made up > "$G/Contents/CodeResources"
REAL_ONE=0 that "nor one with a made-up answer of Apple's" refused "Apple has not checked it" "$G"
forged; echo x >> "$J"; that "nor one that was changed" refused "not whole" "$G"
forged; codesign --force --options runtime --sign - "$G" 2>/dev/null; that "nor one that somebody else signed" refused "not signed by Deverge" "$G"
forged; rm "$J"; sign "$G"; that "nor one that was not built with --release" refused "not built with --release" "$G"
# A licence is missing. Nobody can make public files of such an app by mistake.
forged; plutil -insert not_for_others.0 -string "floor has no licence yet" "$J"; sign "$G"
that "nor one that may not be given to others, and it says why" refused "floor has no licence yet" "$G"
PRIVATE=1 that "but for our own Macs it is packed" pack "$G"
that "under names that no Millryte looks for" eval '[[ -n "$(ls -A "$F")" ]] && ! ls -A "$F" | grep -v -e -private'
find "$F" -type f -delete
forged; plutil -remove not_for_others "$J"; sign "$G"; that "nor one that does not say whether it may" refused "does not say whether" "$G"
forged; plutil -replace tools.1.commit -string "$(head_of floor)" "$J"; sign "$G"; that "nor one from another list" refused "other tools than the list" "$G"
(cd "$M" && cargo build -q --bin millryte-app)
forged; cp "$M/target/debug/millryte-app" "$G/Contents/MacOS/Millryte"; sign "$G"; that "nor one that does not update itself" refused "does not update itself" "$G"
(cd "$M" && MILLRYTE_UPDATES=1 cargo build -q --bin millryte-app)
forged; cp "$M/target/debug/millryte-app" "$G/Contents/MacOS/Millryte"; sign "$G"; that "nor a debug build" refused "a debug build" "$G"
forged; echo "$HOME/x" > "$G/Contents/Resources/x"; sign "$G"; that "nor one with a path of this Mac" refused "folder or the user" "$G"
touch "$M/new"; that "nor with changes that are not committed" refused "not committed"; rm "$M/new"
git -C "$DIR/origin.git" update-ref refs/heads/main "$(git -C "$M" rev-parse HEAD^)"
that "nor from a commit that is not on main" refused "is not on the main branch"
git -C "$M" push -q origin main
commit "$M" later; git -C "$M" push -q origin main
that "nor one from another commit" refused "it was built from"
forged; plutil -replace commit -string "$(git -C "$M" rev-parse HEAD)" "$J"; sign "$G"
that "nor from a commit after the one that set the version" refused "is older than this commit" "$G"
git -C "$M" reset -q --hard HEAD^
SET="$(git -C "$M" rev-parse HEAD)"
git -C "$M" reset -q --hard "$(git -C "$M" commit-tree "HEAD^{tree}" -p HEAD^ -p HEAD -m merge)"; git -C "$M" push -qf origin main
forged; plutil -replace commit -string "$(git -C "$M" rev-parse HEAD)" "$J"; sign "$G"
that "nor from the merge of that commit" refused "is older than this commit" "$G"
git -C "$M" reset -q --hard "$SET"; git -C "$M" push -qf origin main

# As if Apple had checked it, and with a folder for the repository at GitHub. `origin` has the commit all the time.
mkdir "$DIR/checked"; cp "$DIR/apple/xcrun" "$DIR/checked/"
printf '#!/bin/sh\ncase "$*" in *-R=notarized*) exit 0 ;; esac\nexec /usr/bin/codesign "$@"\n' > "$DIR/checked/codesign"; chmod +x "$DIR/checked/codesign"
OURS=https://github.com/devergehq/millryte
that "the app looks for new versions in the same repository" grep -qF "page: \"$OURS\"" "$ROOT/src/update/release.rs"
git clone -q --bare "$M" "$DIR/github.git"; git -C "$DIR/github.git" update-ref refs/heads/main "$SET^"
printf '[url "%s"]\n insteadOf = %s\n' "$DIR/github.git" "$OURS" >> "$GIT_CONFIG_GLOBAL"
REAL_ONE=0 PATH="$DIR/checked:$PATH" that "for the real names, main is the one at GitHub and not that of origin" refused "is not on the main branch of $OURS"
git -C "$DIR/github.git" update-ref refs/heads/main "$SET"
REAL_ONE=0 PATH="$DIR/checked:$PATH" that "and with the commit there, they are made" pack
that "under the names that the app looks for" test "$(ls -A "$F" | tr '\n' ' ')" = "Millryte-v0.0.9-macos.built-from.json Millryte-v0.0.9-macos.zip Millryte-v0.0.9-macos.zip.sha256 "
rm "$F"/Millryte-v0.0.9-macos.*

NOT_NOTARIZED=1 "$M/scripts/pack-release.sh" "$APP" "$F" > "$DIR/said" 2>&1 & P=$!
for ((n = 0; n < 600; n++)); do [[ -z "$(ls "$F"/.packing.*/*.zip 2>/dev/null)" ]] || break; sleep 0.05; done
kill "$P"; wait "$P" 2>/dev/null
that "stopped half-way, it leaves nothing" eval '[[ '"$n"' -lt 600 && -z "$(ls -A "$F")" ]]'
that "the files are made, and the updater would take them" pack
that "they are the three that were promised" test "$(ls -A "$F" | tr '\n' ' ')" = "$Z.built-from.json $Z.zip $Z.zip.sha256 "
that "the sum is right" eval '(cd "$F" && shasum -s -c "$Z.zip.sha256")'
that "the name without the exception is the one that the app looks for" \
  test "$("$APP/Contents/MacOS/Millryte" --zip-name)" = Millryte-v0.0.9-macos.zip
that "files that are there are never replaced" no "is not replaced" pack
mkdir "$DIR/unpacked"; echo x >> "$F/$Z.zip"
that "the updater's own check is really asked" eval '! "$APP/Contents/MacOS/Millryte" --accepts "$F/$Z.zip" "$DIR/unpacked" 2>"$DIR/said" && grep -q "its sum is wrong" "$DIR/said"'
exit $BAD
