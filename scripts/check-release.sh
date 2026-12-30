#!/usr/bin/env bash
# Check the scripts that make a release, with small made-up tools in repositories of its own: scripts/check-release.sh
# It breaks each rule once and looks whether that stops it. It writes only to a folder of its own and never opens the app.
#
# Needs jq, Node and pnpm (PNPM=<version>, 10.17.1 if not given) and fetches nothing else but Millryte's own libraries.
# SIGN_ID=<fingerprint of the company's certificate> also checks the packing. Without it that part is left out, and says so.
#
# GitHub runs its two halves side by side: "tools" is how the tools are built and their licences, "app" is everything else.
set -uo pipefail
PART="${1:-all}"; case "$PART" in all | tools | app) ;; *) echo "scripts/check-release.sh [tools | app]" >&2; exit 64 ;; esac
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/release-lib.sh"
DIR="$(new_folder)" || exit 1; trap 'rm -rf "${DIR:?}"' EXIT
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
  mkdir "$at/docs"; awk -v t="$1" '($1 == "free" || $1 == "sign-off") && $2 == t { print $3, $4 }' "$ROOT/resources/mac-commands.txt" > "$at/docs/page-changes.txt"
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
    echo "$comma{ \"name\": \"$t\", \"version\": \"$version\", \"commit\": \"$commit\", \"repository\": \"file://$R/$t\"$web }"; comma=,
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

change() { # <tool> <file> <command that changes it>. Undone by `undo`.
  WAS="$(head_of "$1")" AT="$1"; (cd "$R/$1" && eval "$3" "$2"); commit "$R/$1" change
}
undo() { git -C "$R/$AT" reset -q --hard "$WAS"; }
# A commit that is not on main, for both halves.
git -C "$R/floor" switch -q -c proposal; echo '// not agreed' >> "$R/floor/src/main.rs"; commit "$R/floor" proposal
PROPOSAL="$(head_of floor)"; git -C "$R/floor" switch -q main

if [[ "$PART" != app ]]; then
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
that "a commit that was not merged stops it" stops "is not on the main branch" floor commit "$PROPOSAL"
that "a program with another version stops it" stops "says its version is 3.0.0, and the list says 3.0.1" floor version 3.0.1
that "another Node stops it" stops "Node 1.2.3 is not installed" review-desk web ', "web": { "node": "1.2.3", "pnpm": "10.17.1" }'
that "a pnpm that is not here stops it" stops "pnpm 10.0.0 is not here" review-desk web ", \"web\": { \"node\": \"$NODE\", \"pnpm\": \"10.0.0\" }"
that "a pnpm that runs every install script stops it" stops "every package" review-desk web ", \"web\": { \"node\": \"$NODE\", \"pnpm\": \"9.15.9\" }"
that "no version of pnpm stops it" stops "needs a version of Node and of pnpm" review-desk web ", \"web\": { \"node\": \"$NODE\" }"
that "a dashboard that the list does not know stops it" stops "the list does not say so" review-desk web ""
list > "$DIR/list.json"
that "another Rust stops it" eval '! build "$DIR/list.json" 1.2.3 && grep -q "Rust 1.2.3 is not installed" "$DIR/said"'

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
change review-desk docs/page-changes.txt "echo 'POST /api/v1/new/{id}' >>"
that "a change on a page that our list does not have stops it" stops "review-desk: POST /api/v1/new/{id} is not in resources/mac-commands.txt"; undo
change floor docs/page-changes.txt "sed -i '' -e '/reopen/d'"
that "and one that only our list has" stops "floor: resources/mac-commands.txt has POST /reopen, and the tool does not"; undo
change rulebook docs/page-changes.txt "rm"
that "and a tool that does not say what its pages change" stops "rulebook: docs/page-changes.txt is missing in this commit"; undo
change drafting-desk docs/page-changes.txt "sed -i '' -e 's/{slug}/{name}/'"
list > "$DIR/list.json"
that "but not another name for a part of a path" build "$DIR/list.json"; undo
mkdir -p "$DIR/none/scripts" "$DIR/none/resources"; cp "$ROOT/scripts/check-pages.sh" "$DIR/none/scripts/"; : > "$DIR/none/resources/mac-commands.txt"
that "with nothing on our list, every change of a page stops it" eval '! "$DIR/none/scripts/check-pages.sh" floor "$R/floor" 2> "$DIR/said" && grep -qF "floor: POST /reopen is not in resources/mac-commands.txt" "$DIR/said"'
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
for L in "MIT AND (ISC" "MIT AND" "()" "MIT OR" "MIT MIT" "MIT WITH x" "MIT WITH" "WITH MIT" "MIT WITH OR MIT" "MIT WITH OR OR MIT" "MIT OR ISC WITH" "(MIT"; do one "$L" LICENSE "$MIT"; that "\"$L\" is not taken for a licence" says "decided on yet: $L"; done
one "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT" LICENSE "$MIT"; that "a licence with an exception is passed over for another choice" eval 'fine && row MIT'
for L in "Apache-2.0 WITH LLVM-exception" "MIT AND Apache-2.0 WITH LLVM-exception" "Apache-2.0 WITH LLVM-exception AND MIT" "(MIT OR GPL-3.0-only WITH x) AND Apache-2.0 WITH y" "Nobody-1.0" "Nobody-1.0 OR Apache-2.0 WITH LLVM-exception"; do
  one "$L" LICENSE "$MIT $(cat "$ROOT/LICENSE")"; that "\"$L\" leaves no choice that fits" says "decided on yet: $L"
done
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
fi
[[ "$PART" != tools ]] || exit $BAD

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

# ---- Whether everybody can read a tool. A server with one repository, which answers in many ways.
# Its branch "proposal" comes along.
mkdir -p "$DIR/web"; git clone -q --bare "$R/floor" "$DIR/web/floor.git"
git -C "$DIR/web/floor.git" update-server-info
cat > "$DIR/web.py" <<'P'
import base64, functools, http.server, sys
class S(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        how, self.path = self.path[1:].split("/", 1); self.path = "/" + self.path
        if how == "closed" and self.headers.get("Authorization") == "Basic " + base64.b64encode(b"me:secret").decode(): how = "open"
        if how == "open": return super().do_GET()
        self.send_response({"closed": 401, "moved": 302, "empty": 200, "cut": 200}.get(how) or int(how))
        if how == "closed": self.send_header("WWW-Authenticate", 'Basic realm="x"')
        if how == "moved": self.send_header("Location", "/open" + self.path)
        self.send_header("Content-Length", "500" if how == "cut" else "0"); self.end_headers()
        if how == "cut": self.wfile.write(b"0123"); self.close_connection = True
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(S, directory=sys.argv[1]))
open(sys.argv[2], "w").write(str(s.server_port)); s.serve_forever()
P
python3 "$DIR/web.py" "$DIR/web" "$DIR/web-port" & WEB=$!
for ((n = 0; n < 100; n++)); do [[ ! -s "$DIR/web-port" ]] || break; sleep 0.1; done
SITE="http://127.0.0.1:$(cat "$DIR/web-port")" C="$(head_of floor)"
reads() { FOR_EVERYBODY="${ONLY:-$SITE/}" everybody_reads "$@"; }
that "a commit on main that everybody can read is known as one" reads "$SITE/open/floor.git" "$C"
that "one that is only on another branch is not" eval 'git -C "$DIR/web/floor.git" merge-base --is-ancestor "$PROPOSAL" proposal && ! reads "$SITE/open/floor.git" "$PROPOSAL"'
that "nor one that is not there, or not a whole one" eval '! reads "$SITE/open/floor.git" 0123456789012345678901234567890123456789 && ! reads "$SITE/open/floor.git" "${C:0:12}" && ! reads "$SITE/open/floor.git" FETCH_HEAD && ! reads "$SITE/open/floor.git" ""'
for HOW in closed moved empty cut 403 404 429 500 503; do that "nor is it one if the answer is: $HOW" eval '! reads "$SITE/$HOW/floor.git" "$C"'; done
that "nor if nobody answers" eval '! ONLY=http://127.0.0.1:9/ reads http://127.0.0.1:9/floor.git "$C"'
that "nor in another place than the one that counts" eval '! ONLY="$SITE/closed/" reads "$SITE/open/floor.git" "$C"'
that "nor anywhere but at GitHub" eval 'for A in "$SITE/open/floor.git" "$R/floor" "file://$R/floor" git@github.com:devergehq/floor.git ssh://git@github.com/devergehq/floor.git https://github.com.example.com/floor.git; do ! everybody_reads "$A" "$C" || exit 1; done'
# Each way with which git itself can read the closed one, to see that the question is asked without it.
signed_in() { env "$@" GIT_TERMINAL_PROMPT=0 git ls-remote "$SITE/closed/floor.git" HEAD 2>/dev/null | grep -q "$C" && ! (export "$@"; reads "$SITE/closed/floor.git" "$C"); }
mkdir "$DIR/me"; echo "machine 127.0.0.1 login me password secret" > "$DIR/me/.netrc"; chmod 600 "$DIR/me/.netrc"
printf '#!/bin/sh\ncase "$1" in User*) echo me ;; *) echo secret ;; esac\n' > "$DIR/me/ask"; chmod +x "$DIR/me/ask"
printf '[credential]\n helper = "!f() { echo username=me; echo password=secret; }; f"\n' > "$DIR/me/helper"
printf '[url "%s"]\n insteadOf = %s\n' "$DIR/web/floor.git" "$SITE/closed/floor.git" > "$DIR/me/copy"
that "a sign-in in .netrc does not count" signed_in HOME="$DIR/me"
that "nor one that a program gives" signed_in GIT_ASKPASS="$DIR/me/ask"
that "nor a stored one" signed_in GIT_CONFIG_GLOBAL="$DIR/me/helper"
that "nor one in a variable" signed_in GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.extraHeader GIT_CONFIG_VALUE_0="Authorization: Basic $(printf me:secret | /usr/bin/base64)"
that "nor a copy that stands in for it" signed_in GIT_CONFIG_GLOBAL="$DIR/me/copy"
list > "$DIR/list.json"
that "a list of such tools is for everybody" eval '[[ -z "$(FOR_EVERYBODY="file://$R/" not_public "$DIR/list.json")" ]]'
that "and one closed tool is named" eval 'sed "s|file://$R/floor|file://$R/closed|" "$DIR/list.json" > "$DIR/list2.json" && FOR_EVERYBODY="file://$R/" not_public "$DIR/list2.json" > "$DIR/said" && [[ "$(wc -l < "$DIR/said")" -eq 1 ]] && grep -q "^  floor: not everybody" "$DIR/said"'
that "a list without tools, or with half of one, is no answer" eval 'echo "{ \"tools\": [] }" > "$DIR/list2.json"; ! (not_public "$DIR/list2.json") 2>/dev/null && echo "{ \"tools\": [ { \"name\": \"floor\" } ] }" > "$DIR/list2.json" && ! (not_public "$DIR/list2.json") 2>/dev/null'
kill "$WEB"; wait "$WEB" 2>/dev/null

# ---- Apple's check, with stand-ins for Apple's programs: nothing is uploaded.
mkdir "$DIR/apple" "$DIR/some" "$DIR/some/Millryte.app"
cat > "$DIR/apple/xcrun" <<'P'
#!/bin/sh
echo "$1 $2" >> "$ASKED"
case "$1 $2" in
  "notarytool submit") echo "$*" > "$ASKED.how"; [ -z "$STATUS" ] || echo "{ \"id\": \"abc\", \"status\": \"$STATUS\" }"; exit "${SUBMIT:-0}" ;;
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
that "it signs in with what is stored on this Mac" grep -qF -- "--keychain-profile me --wait" "$ASKED.how"
with_key() { : > "$ASKED"; env "$@" STATUS=Accepted PATH="$DIR/apple:$PATH" "$ROOT/scripts/notarize.sh" "$DIR/some/Millryte.app" --key "$DIR/key.p8" > "$DIR/said" 2>&1; }
echo key > "$DIR/key.p8"
that "or with a team key" eval 'with_key ASC_KEY_ID=K1 ASC_ISSUER_ID=I1 && grep -qF -- "--key $DIR/key.p8 --key-id K1 --issuer I1 --wait" "$ASKED.how"'
that "but not with half of one" eval '! with_key ASC_KEY_ID=K1 ASC_ISSUER_ID= && [[ ! -s "$ASKED" ]]'
: > "$DIR/key.p8"; that "nor with an empty one" eval '! with_key ASC_KEY_ID=K1 ASC_ISSUER_ID=I1 && [[ ! -s "$ASKED" ]]'

# ---- The whole app, from a copy of this repository as it is here, with the made-up tools on its list.
M="$DIR/millryte"; mkdir "$M" "$DIR/app"; git init -q "$M"
(cd "$ROOT" && git ls-files -z --cached --others --exclude-standard | xargs -0 tar cf - ) | tar xf - -C "$M"
sed -i '' -e '1,/^version/s/^version = .*/version = "0.0.8"/' "$M/Cargo.toml"
# There, the made-up tools are what everybody can read.
sed -i '' -e "s|^FOR_EVERYBODY=.*|FOR_EVERYBODY=file://$R/|" "$M/scripts/release-lib.sh"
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

# ---- The steps on GitHub, in a copy of the app's repository. GitHub, Apple and the keychain are stand-ins.
H="$DIR/on-github"; git clone -q "$M" "$H"; git clone -q --bare "$M" "$DIR/public.git"
cp "$GIT_CONFIG_GLOBAL" "$DIR/gitconfig-there"
printf '[url "%s"]\n insteadOf = https://github.com/devergehq/millryte\n' "$DIR/public.git" >> "$DIR/gitconfig-there"
step() { GIT_CONFIG_GLOBAL="$DIR/gitconfig-there" PATH="$DIR/there:$PATH" "$H/scripts/on-github.sh" "$@" > "$DIR/said" 2>&1; }
that "the tag of this version is taken" step tag v0.0.9
that "but not that of another version" no "this commit is version 0.0.9" step tag v0.0.8
for T in v0.0.9-1 0.0.9 v0.0 vnext; do that "nor $T" no "looks like v1.2.3" step tag "$T"; done
git -C "$DIR/public.git" update-ref refs/heads/main "$(git -C "$M" rev-parse HEAD^)"
that "nor on a commit that is not on main" no "is not on the main branch" step tag v0.0.9
commit "$H" later; git -C "$H" push -q "$DIR/public.git" +HEAD:main
that "nor on a commit after the one that set the version" no "is older than this commit" step tag v0.0.9
git -C "$H" reset -q --hard HEAD^

# Each line of $RUNS is a run: event, status, conclusion, and a commit if it is another one.
export RUNS="$DIR/runs"; cat > "$DIR/runs-there" <<'P'
#!/bin/bash
# api <address> --jq <what>
[[ $# == 4 && "$1 $3" == "api --jq" && "$2" == "repos/devergehq/millryte/actions/workflows/ci.yml/runs?head_sha="*"&per_page=100" && -e "$RUNS" ]] || exit 9
C="${2#*head_sha=}"; C="${C%%&*}"
while read -r EVENT STATUS END SHA; do
  jq -n --arg e "$EVENT" --arg s "$STATUS" --arg c "$END" --arg h "${SHA:-$C}" '{event: $e, status: $s, conclusion: (if $c == "null" then null else $c end), head_sha: $h, html_url: "run-of-\($e)"}'
done < "$RUNS" | jq -s '{workflow_runs: .}' | jq -r "$4"
P
chmod +x "$DIR/runs-there"; mkdir "$DIR/there"; ln -s "$DIR/runs-there" "$DIR/there/gh"
runs() { printf '%s\n' "$@" > "$RUNS"; step passed; }
that "a commit whose checks have passed is taken" runs "push completed success"
that "also if they were only started by hand" runs "workflow_dispatch completed success"
that "and if there is more than one run" runs "workflow_dispatch completed success" "push completed success"
that "but not one whose checks never ran" no "the checks never ran" eval ': > "$RUNS"; step passed'
that "nor one that only its pull request has checked" no "the checks never ran" runs "pull_request completed success"
that "nor with the checks of another commit" no "the checks never ran" runs "push completed success 0123456789012345678901234567890123456789"
for END in "completed failure" "completed cancelled" "completed timed_out" "completed skipped" "in_progress null" "queued null"; do
  that "nor with a run that is: $END" no "$END run-of-push" runs "push $END"
done
that "a run that passed does not hide one that failed, which is named" no "completed failure run-of-push" runs "workflow_dispatch completed success" "push completed failure" "workflow_dispatch completed success"
that "nor one that was started by hand and failed" no "completed failure run-of-workflow_dispatch" runs "workflow_dispatch completed failure" "push completed success"
that "a pull request that failed does not matter" runs "pull_request completed failure" "push completed success"
that "and no answer from GitHub is no yes" no "GitHub does not say" eval 'rm "$RUNS"; step passed'
rm "$DIR/there/gh"

that "it knows which Node and pnpm the tools need" eval 'step versions && [[ "$(cat "$DIR/said")" == "node=$NODE
pnpm=$PNPM $PNPM" ]]'

that "tools that everybody can read are built" step tools
sed -i '' -e "s|file://$R/floor|file://$R/closed|" "$H/resources/tools.json"
that "one that not everybody can read stops the first job" no "floor: not everybody can read" step tools
git -C "$H" checkout -q .

# What a tool says when it cannot be built.
change floor src/main.rs "echo 'compile_error!(\"PRIVATE WORDS\");' >>"
list > "$H/resources/tools.json"; undo; git -C "$R/floor" branch -q broken "$(field "$H/resources/tools.json" tools.2.commit)"
git -C "$R/floor" symbolic-ref HEAD refs/heads/broken; commit "$H" broken; mkdir "$DIR/there-app"
that "a tool that cannot be built is named" no "the build stopped at: floor." step build "$DIR/there-app"
that "and nothing else is said about it" eval '[[ "$(wc -l < "$DIR/said")" -eq 2 ]] && ! grep -q -e PRIVATE -e "$DIR" -e error "$DIR/said"'
# So that the check above can fail.
that "though the build itself does say it" eval '! SIGN_ID=- "$H/scripts/bundle-mac.sh" --release "$DIR/there-app" > "$DIR/said" 2>&1 && grep -q "PRIVATE WORDS" "$DIR/said"'
git -C "$R/floor" symbolic-ref HEAD refs/heads/main; git -C "$H" reset -q --hard HEAD^
sed -i '' -e '1,/^version/s/^version = .*/version = "0.0.10"/' "$H/Cargo.toml"; commit "$H" "without the lock file"
that "and so is Millryte itself" no "the build stopped at: Millryte itself." step build "$DIR/there-app"
git -C "$H" reset -q --hard HEAD^

# The rest with the app from above.
printf '#!/bin/sh\necho PRIVATE WORDS; ditto "%s" "$2/Millryte.app"\n' "$APP" > "$H/scripts/bundle-mac.sh"
that "a build that works says nothing" eval 'step build "$DIR/there-app" && [[ -d "$DIR/there-app/Millryte.app" && ! -s "$DIR/said" ]]'
that "the app is handed on under a name that is no release" eval 'step wrap "$DIR/there-app" not-packed && [[ -s "$DIR/there-app/not-packed-not-a-release.zip" ]]'
that "and under no other name" eval '! step wrap "$DIR/there-app" Millryte'
that "only its sum is said" eval 'step wrap "$DIR/there-app" not-signed && [[ "$(cat "$DIR/said")" =~ ^sum=[0-9a-f]{64}$ ]]'
SUM="$(sed 's/sum=//' "$DIR/said")" U="$DIR/there-app/not-signed-not-a-release.zip"
export GH="$DIR/gh"; mkdir "$GH" # is: draft or public. files/: what is on it
cat > "$DIR/there/gh" <<'P'
#!/bin/bash
echo "$*" >> "$GH/asked"
[[ "$1" == release ]] || exit 9
case "$2" in
  list) [[ ! -e "$GH/is" ]] || echo v0.0.9 ;;
  view) [[ -e "$GH/is" ]] || exit 1
        case "$*" in *isDraft*) if [[ "$(cat "$GH/is")" == draft ]]; then echo true; else echo false; fi ;; *assets*) ls "$GH/files" ;; esac ;;
  create) [[ " $* " == *" --draft "* && " $* " == *" --verify-tag "* ]] && echo draft > "$GH/is" || echo public > "$GH/is"; mkdir -p "$GH/files" ;;
  edit) [[ "$*" == "release edit v0.0.9 --draft --title PRIVATE, do not publish: Millryte v0.0.9" ]] || exit 9; echo "$6" > "$GH/title" ;;
  upload) shift 3; for F in "$@"; do [[ "$F" == --* ]] || cp "$F" "$GH/files/"; done ;;
  download) [[ -e "$GH/files/$5" ]] && cp "$GH/files/$5" "$7/" ;;
  delete-asset) rm "$GH/files/$4" ;;
  *) exit 9 ;;
esac
P
chmod +x "$DIR/there/gh"
that "with no release there is nothing to clear" step clear v0.0.9
that "the first file makes a draft" eval 'step save v0.0.9 "$U" && [[ "$(cat "$GH/is")" == draft && "$(ls "$GH/files")" == "${U##*/}" ]]'
that "and a draft says that nobody may publish it" grep -q -- "--title PRIVATE, do not publish" "$GH/asked"
mkdir "$DIR/back"
that "also one that was there with another title" eval 'echo "Millryte v0.0.9" > "$GH/title"; step save v0.0.9 "$U" && grep -q "^PRIVATE, do not publish" "$GH/title" && [[ "$(cat "$GH/is")" == draft ]]'
that "the app comes back whole" eval 'step fetch v0.0.9 not-signed "$SUM" "$DIR/back" && codesign --verify --deep --strict "$DIR/back/Millryte.app"'
that "but not if somebody changed it" eval 'echo x >> "$GH/files/${U##*/}"; rm -r "$DIR/back"; mkdir "$DIR/back"; ! step fetch v0.0.9 not-signed "$SUM" "$DIR/back" && [[ ! -e "$DIR/back/Millryte.app" ]]'
that "nor without a sum" eval '! step fetch v0.0.9 not-signed "" "$DIR/back"'
that "at the end both are taken off, and the rest stays" eval 'echo x > "$DIR/x.zip"; step save v0.0.9 "$DIR/x.zip" "$DIR/there-app/not-packed-not-a-release.zip" &&
  [[ "$(ls "$GH/files" | wc -l)" -eq 3 ]] && step clear v0.0.9 && [[ "$(ls "$GH/files")" == x.zip ]]'
that "and once more is no fault" step clear v0.0.9
echo public > "$GH/is"
that "a release that people can see is not changed" eval '! step save v0.0.9 "$U" && grep -q "not a draft any more" "$DIR/said" && [[ "$(ls "$GH/files")" == x.zip ]]'
that "no step ever publishes one" eval '! grep "release edit" "$GH/asked" | grep -qv -- " --draft --title PRIVATE, " && ! grep -q "draft=false" "$GH/asked" "$ROOT/scripts/on-github.sh" "$ROOT/.github/workflows/release.yml" && ! grep "release edit" "$ROOT/scripts/on-github.sh" "$ROOT/.github/workflows/release.yml" | grep -qv -- " --draft --title "'

that "the certificate is never put into a keychain outside GitHub" eval '! GITHUB_ACTIONS= P12=eA== P12_PASSWORD=x step certificate && grep -q "only for GitHub" "$DIR/said"'
cat > "$DIR/there/security" <<'P'
#!/bin/bash
echo "$1" >> "$GH/keychain"
case "$1" in
  find-identity) for ((i = 1; i <= CERTS; i++)); do echo "  $i) 0123456789ABCDEF0123456789ABCDEF0123456$i \"Developer ID Application: Somebody (TEAM)\""; done ;;
  list-keychains) [[ $# -gt 3 ]] && printf '%s\n' "${@:5}" > "$GH/keychains" || echo '    "/a folder/login.keychain-db"' ;;
esac
P
chmod +x "$DIR/there/security"; export GITHUB_ENV="$DIR/github-env"
cert() { : > "$GITHUB_ENV"; GITHUB_ACTIONS=true RUNNER_TEMP="$DIR" P12="$(echo made-up | /usr/bin/base64)" P12_PASSWORD="the password" CERTS="$1" step certificate; }
that "the certificate's fingerprint is handed on" eval 'cert 1 && [[ "$(cat "$GITHUB_ENV")" == SIGN_ID=0123456789ABCDEF0123456789ABCDEF01234561 ]]'
that "the other keychains stay" eval '[[ "$(cat "$GH/keychains")" == "$DIR/millryte.keychain-db
/a folder/login.keychain-db" ]]'
that "and the certificate is in no file" eval '[[ -z "$(left)" ]] && ! grep -q "the password" "$DIR/said"'
that "none stops it, and so do two" eval '! cert 0 && ! cert 2 && [[ ! -s "$GITHUB_ENV" ]]'
rm "$DIR/there/security"

# With a stand-in for the packing itself, which is checked below.
printf '#!/bin/sh\necho "private: ${PRIVATE:-no}"\n' > "$H/scripts/pack-release.sh"
that "an app for everybody is packed as one" eval 'PRIVATE=1 step pack "$APP" "$DIR" && [[ "$(cat "$DIR/said")" == "private: no" ]]'
rm -rf "$DIR/back"; mkdir "$DIR/back"; ditto "$APP" "$DIR/back/Millryte.app"; B="$DIR/back/Millryte.app"
plutil -insert not_for_others.0 -string "PRIVATE WORDS" "$B/Contents/Resources/built-from.json"
that "one with a licence missing is packed for our own Macs, without saying which" eval 'step pack "$B" "$DIR" && grep -qx "private: 1" "$DIR/said" && ! grep -q "PRIVATE WORDS" "$DIR/said"'
sed -i '' -e "s|file://$R/floor|file://$R/closed|" "$H/resources/tools.json"
that "and so is one with every licence and a tool that not everybody can read" eval 'step pack "$APP" "$DIR" && grep -qx "private: 1" "$DIR/said" && ! grep -q floor "$DIR/said"'
git -C "$H" checkout -q resources/tools.json
sed -i '' -e "s|file://$R/floor|file://$R/closed|" "$M/resources/tools.json"; mkdir "$DIR/none"
packs() { NOT_NOTARIZED=1 "$M/scripts/pack-release.sh" "$APP" "$DIR/none" > "$DIR/said" 2>&1; }
that "the packing itself refuses it for everybody" no "floor: not everybody can read" packs
that "but for our own Macs it goes on to the next check" eval 'PRIVATE=1 packs; ! grep -q "not everybody" "$DIR/said"'
rm -r "$DIR/none"; git -C "$M" checkout -q resources/tools.json
that "an app that was built without the certificate can be signed later" eval '! codesign --verify --deep --strict "$B" 2>/dev/null && SIGN_ID=- "$ROOT/scripts/sign-mac.sh" "$B" --timestamp 2>"$DIR/said" && codesign --verify --deep --strict "$B"'
that "and each program keeps its own identifier" eval '[[ "$(for P in MacOS/Millryte Helpers/millryte Helpers/launcher Helpers/millryte-helper Helpers/floor; do codesign -dv "$B/Contents/$P" 2>&1 | sed -n "s/^Identifier=au.com.deverge.//p"; done | tr "\n" " ")" == "millryte millryte.command millryte.launcher millryte.helper millryte.tool.floor " ]]'

Y="$ROOT/.github/workflows/release.yml"
that "every action is one exact commit" eval 'grep -q "uses:" "$Y" && ! grep "uses:" "$Y" | grep -qvE "@[0-9a-f]{40} #"'
that "only a tag starts it" eval '[[ "$(sed -n "/^on:/,/^$/p" "$Y" | tr -d " \n")" == "on:push:tags:['"'v*'"']" ]]'
that "it keeps no artifact and no cache" eval '! grep -v "^ *#" "$Y" | grep -qiE "artifact|cache"'
job() { awk -v J="  $1:" '/^  [a-z]+:$/ { on = ($0 == J) } on && !/^ *#/' "$Y"; }
that "the first job asks for the tag, for the checks and for the tools, and no fault is passed over" eval '
  [[ "$(job check | sed -n "s/^ *\(- \)*run: //p")" == "scripts/on-github.sh tag \"\$GITHUB_REF_NAME\"
scripts/on-github.sh passed
scripts/on-github.sh tools" ]] && ! grep -q "continue-on-error" "$Y"'
that "and it can only read" eval '[[ "$(job check | sed -n "/^    permissions:/,/^    steps:/s/^      //p" | xargs)" == "contents: read actions: read" ]]'
that "no job begins before the one that it needs" eval '[[ "$(for J in check build sign pack; do job "$J" | sed -n "s/^    needs: /$J: /p"; done)" == "build: check
sign: build
pack: sign" ]]'
# plutil reads the list of tools, and only macOS has it.
that "every job but the last is on macOS, and that one reads no list" eval '[[ "$(for J in check build sign pack clear; do job "$J" | sed -n "s/^    runs-on: /$J: /p"; done | grep -v ": macos-")" == "clear: ubuntu-24.04" ]] &&
  ! sed -n "/^clear)/,/;;/p" "$ROOT/scripts/on-github.sh" | grep -qE "field|plutil|not_public|not_for_others"'
that "only the job that signs has a key" eval '[[ "$(for J in $(sed -n "/^jobs:/,\$s/^  \([a-z]*\):\$/\1/p" "$Y"); do
  echo "$J: $(job "$J" | grep -oE "secrets[.[][A-Za-z0-9_]*|^    environment: .*" | sort -u | xargs)"; done)" == "check: 
build: 
sign: environment: release secrets.ASC_ISSUER_ID secrets.ASC_KEY_ID secrets.ASC_KEY_P8 secrets.MACOS_CERT_P12 secrets.MACOS_CERT_PASSWORD
pack: 
clear: " ]]'
# GitHub does not mind small or capital letters here.
that "and no secret is used in any other way, or outside a job" eval '
  [[ "$(grep -v "^ *#" "$Y" | grep -oi secrets | wc -l)" -eq 5 && "$(grep -v "^ *#" "$Y" | grep -oE "\\\$\{\{ secrets\.[A-Z0-9_]+ \}\}" | sort -u | wc -l)" -eq 5 ]]'
# All of our scripts that it runs.
that "the job that signs does not pack, and starts nothing out of the app" eval '
  [[ "$(job sign | grep -oE "scripts/[a-z-]+\.sh( [a-z]+)?" | sort -u | xargs)" == "scripts/notarize.sh scripts/on-github.sh certificate scripts/on-github.sh fetch scripts/on-github.sh save scripts/on-github.sh wrap scripts/sign-mac.sh" ]] &&
  ! job sign | grep -q "Contents/" && ! grep -qE "^ *\"?\\\$(C|APP|1)/|\\\$\(\"\\\$(C|APP|1)/" "$ROOT/scripts/sign-mac.sh" "$ROOT/scripts/notarize.sh"'

# ---- Publishing, with stand-ins for GitHub and for Apple's programs.
P="$DIR/publish"; git clone -q "$M" "$P"; git clone -q --bare "$M" "$DIR/site.git"
cp "$DIR/gitconfig" "$DIR/gitconfig-site"; printf '[url "%s"]\n insteadOf = https://github.com/devergehq/millryte\n' "$DIR/site.git" >> "$DIR/gitconfig-site"
site() { git -C "$P" push -qf "$DIR/site.git" HEAD:main "${1:-HEAD}:refs/tags/v0.0.9"; }
export WEB="$DIR/draft"; mkdir "$DIR/tools-there" "$DIR/ready"
cat > "$DIR/tools-there/gh" <<'G'
#!/bin/bash
[[ "$2" != */ci.yml/runs* ]] || exec "$WEB/../runs-there" "$@"
if [[ "$*" == "api -X POST repos/devergehq/millryte/releases/generate-notes -f tag_name=v0.0.9 --jq .body" ]]; then cat "$WEB/new-text"; exit; fi
[[ " $* " == *" -R devergehq/millryte "* ]] || exit 9
if [[ "$1 $2" == "release list" ]]; then [[ " $* " == *" --exclude-drafts "* ]] && cat "$WEB/out"; exit; fi
[[ "$1 $3" == "release v0.0.9" ]] || exit 9
case "$2" in
  view) [[ -e "$WEB/is" ]] || exit 1; cat "$WEB/is"; echo x >> "$WEB/looked"
        [[ ! -e "$WEB/changes" || "$(wc -l < "$WEB/looked")" -lt 2 ]] || echo x >> "$WEB/files/$(ls "$WEB/files" | head -1)"
        for F in "$WEB"/files/*; do echo "${F##*/} id $(shasum "$F" | cut -d" " -f1)"; done ;;
  download) cp "$WEB"/files/* "$7/" ;;
  edit) echo "$*" > "$WEB/edit" ;;
  *) exit 9 ;;
esac
G
printf '#!/bin/sh\n[ -z "$NO_TICKET" ]\n' > "$DIR/tools-there/xcrun"
printf '#!/bin/sh\ncase "$*" in *-R=notarized*) [ -z "$NOT_CHECKED" ] ;; *"$(cat "$WEB/rule")"*) [ -z "$NOT_OURS" ] ;; *) exit 1 ;; esac\n' > "$DIR/tools-there/codesign"
chmod +x "$DIR"/tools-there/*
Z0=Millryte-v0.0.9-macos J="$DIR/ready/Millryte.app/Contents/Resources/built-from.json"
# The files as scripts/pack-release.sh makes them, with <command> run on the app before. $J is its built-from.json.
ready() { rm -rf "$DIR/ready"; mkdir "$DIR/ready"; ditto "$APP" "$DIR/ready/Millryte.app"
  plutil -replace commit -string "$(git -C "$P" rev-parse HEAD)" "$J"; "$@"
  rm -rf "$WEB"; mkdir -p "$WEB/files"; echo true > "$WEB/is"; echo "push completed success" > "$RUNS"; echo v0.0.8 > "$WEB/out"; echo "a new text" > "$WEB/new-text"; printf '%s' "$OURS" > "$WEB/rule"; cp "$J" "$WEB/files/$Z0.built-from.json"
  ditto -c -k --sequesterRsrc --keepParent "$DIR/ready/Millryte.app" "$WEB/files/$Z0.zip"; (cd "$WEB/files" && shasum -a 256 "$Z0.zip" > "$Z0.zip.sha256"); }
publish() { GIT_CONFIG_GLOBAL="$DIR/gitconfig-site" PATH="$DIR/tools-there:$PATH" "$P/scripts/publish-release.sh" "${1:-v0.0.9}" > "$DIR/said" 2>&1; }
stays() { no "$1" publish && [[ ! -e "$WEB/edit" ]]; }
site; ready true; YML="$P/.github/workflows/release.yml"; cp "$YML" "$DIR/release.yml"
that "a commit whose checks failed is not published" eval 'echo "push completed failure" > "$RUNS"; stays "not every run of the checks has passed"'
that "nor one whose checks never ran" eval ': > "$RUNS"; stays "the checks never ran"'
echo "push completed success" > "$RUNS"
for LINE in '          TOKEN: ${{ secrets.TOOLS_READ_TOKEN }}' '    environment: release-build' '      - run: scripts/on-github.sh sources x'; do
  { cat "$DIR/release.yml"; echo "$LINE"; } > "$YML"; git -C "$P" commit -qa --amend --no-edit; site
  that "nothing is published while the release job has: ${LINE##*  }" stays "can still read private tools"
done
cp "$DIR/release.yml" "$YML"
for LINE in '# TOKEN: ${{ secrets.TOOLS_READ_TOKEN }}' ''; do echo "$LINE" >> "$P/.github/workflows/release.yml"; done
git -C "$P" commit -qa --amend --no-edit
that "nor a commit that GitHub does not have on main" stays "is not on the main branch"
git -C "$P" push -qf "$DIR/site.git" HEAD:main; ready true
that "nor one that is not the tag at GitHub" stays "at GitHub v0.0.9 is"
site; that "nor under another tag" eval '! publish v0.0.8 && [[ ! -e "$WEB/edit" ]]'
that "a version for everybody is published" eval 'publish && grep -q -- "--draft=false" "$WEB/edit"'
that "with its name, as the latest, and not as a pre-release" eval 'grep -q -- "--title Millryte v0.0.9 " "$WEB/edit" && grep -q -- "--latest" "$WEB/edit" && grep -q -- "--prerelease=false" "$WEB/edit"'
that "with a text that GitHub wrote anew" grep -q -- "--notes a new text --" "$WEB/edit"
ready true; printf 'v0.0.8\nv0.0.10\n' > "$WEB/out"; that "but not if a newer one is out" stays "a newer version than v0.0.9 is out"
ready true; rm "$WEB/out"; that "nor if GitHub does not say what is out" stays "does not say which versions"
ready true; : > "$WEB/new-text"; that "nor without a new text" stays "does not write a text"
ready true; : > "$WEB/out"; that "the very first version has none before it" publish
rm "$WEB/edit"; echo false > "$WEB/is"; that "one that is out already is left alone" stays "is not a draft"
ready true; mv "$R/floor" "$R/floor-closed"; that "nor one with a tool that not everybody can read any more" stays "floor: not everybody can read"
that "PRIVATE=1 does not change that" eval 'export PRIVATE=1; stays "floor: not everybody can read"; X=$?; unset PRIVATE; [[ $X == 0 ]]'; mv "$R/floor-closed" "$R/floor"
for F in built-from.json zip zip.sha256; do mv "$WEB/files/$Z0.$F" "$WEB/files/$Z0-private.$F"; done; that "nor private files" stays "exactly the three files"
ready true; echo x > "$WEB/files/not-signed-not-a-release.zip"; that "nor with a fourth file" stays "exactly the three files"
ready true; rm "$WEB/files/$Z0.zip.sha256"; that "nor with one missing" stays "exactly the three files"
ready true; echo x >> "$WEB/files/$Z0.zip"; that "nor with a wrong sum" stays "the sum of the zip is wrong"
ready plutil -insert not_for_others.0 -string "x has no licence yet" "$J"; that "nor with a licence missing" stays "x has no licence yet"
ready true; echo " " >> "$WEB/files/$Z0.built-from.json"; that "nor if the file beside the app says something else" stays "something else than the file beside it"
ready plutil -replace tools.2.commit -string "$(head_of rulebook)" "$J"; that "nor with a tool that is not the one on the list" stays "other tools than the list"
ready plutil -replace version -string 0.0.8 "$J"; that "nor if it says that it is another version" stays "it says that it is 0.0.8"
ready true; echo x > "$DIR/more"; (cd "$DIR" && zip -q "$WEB/files/$Z0.zip" more); (cd "$WEB/files" && shasum -a 256 "$Z0.zip" > "$Z0.zip.sha256")
that "nor with something beside the app in the zip" stays "something else than Millryte.app"
ready true; echo "made up" | zip -qz "$WEB/files/$Z0.zip" 2>/dev/null >&2; (cd "$WEB/files" && shasum -a 256 "$Z0.zip" > "$Z0.zip.sha256")
that "nor with a comment in the zip" stays "the zip has a comment"
ready plutil -replace commit -string "$C" "$J"; that "nor if it was built from another commit" stays "it was built from"
ready true; NOT_OURS=1 that "nor if somebody else signed it" stays "not signed by Deverge"
NOT_CHECKED=1 that "nor if Apple has not checked it" stays "Apple has not checked it"
NO_TICKET=1 that "nor without Apple's answer in it" stays "Apple has not checked it"
rm -f "$WEB/looked"; touch "$WEB/changes"; that "nor if a file changes meanwhile" stays "changed while it was checked"
ready true; rm "$WEB/is"; that "nor without a draft" stays "there is no draft"
that "and it leaves nothing behind" eval '[[ -z "$(left)" ]]'
unset WEB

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
