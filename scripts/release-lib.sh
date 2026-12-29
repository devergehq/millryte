# shellcheck shell=bash
# For the scripts that make a release: bundle-mac.sh --release, build-tools.sh, sign-mac.sh, notarize.sh, pack-release.sh,
# publish-release.sh and on-github.sh. The scripts that check or show something take their folder from here, too. Not run by itself.

# Git sets these for its hooks, for one. With GIT_DIR, every git here would work on that repository.
# shellcheck disable=SC2046
unset $(git rev-parse --local-env-vars)

fail() { echo "${0##*/}: $*" >&2; exit 64; }
# macOS's own `mktemp -d` does not look at TMPDIR.
new_folder() { local at; at="$(mktemp -d "${TMPDIR:-/tmp}/millryte.XXXXXX")" && (cd "$at" && pwd -P); }
# Fails if it is not there, and says nothing then: plutil of macOS 15 writes what went wrong where the answer would be.
field() { local is; is="$(plutil -extract "$2" raw "$1" 2>/dev/null)" && printf '%s\n' "$is"; } # <file> <path>
sum_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
rust_version() { sed -n 's/^channel = "\(.*\)"/\1/p' "$1/rust-toolchain.toml"; }
# Of the package itself, never of a dependency. Reads Cargo.toml from its input.
package_version() { awk '/^\[/ { on = ($0 == "[package]") } on && /^version = "/ { split($0, a, "\""); print a[2]; exit }'; }

# Everything of Millryte itself comes from one commit, or nobody could say later what is in the app.
one_commit() { # <folder of Millryte>
  [[ "$(git -C "$1" rev-parse --is-shallow-repository)" == false ]] \
    || fail "this copy of Millryte does not have all its commits, and the build number is their count"
  [[ -z "$(git -C "$1" status --porcelain)" ]] || fail "Millryte has changes that are not committed"
}

# A commit can also be on an open pull request, which nobody has agreed to. The repository itself says which branch counts.
# Leaves the commits in <folder>, a repository that may be new.
on_main() { # <folder> <repository> <commit>
  GIT_TERMINAL_PROMPT=0 git -C "$1" fetch -q --no-tags "$2" HEAD || fail "$2 cannot be read"
  git -C "$1" merge-base --is-ancestor "$3" FETCH_HEAD 2>/dev/null || fail "$3 is not on the main branch of $2"
}

# So a version is one commit and no other, whoever packs it and wherever. A merge has several parents, and one of them can be the
# commit that set it.
set_here() { # <folder of Millryte> <version>
  local before; for before in $(git -C "$1" rev-parse "HEAD^@"); do
    [[ "$(git -C "$1" show "$before:Cargo.toml" | package_version)" != "$2" ]] \
      || fail "version $2 is older than this commit. A release needs a number of its own, set in its last commit"
  done
}

# Cargo also reads the settings in every folder above the one it builds in, and nothing turns that off.
no_settings_above() { # <folder>
  local at="$1" f
  while [[ "$at" != / ]]; do
    at="$(dirname "$at")"
    for f in "${at%/}/.cargo/config" "${at%/}/.cargo/config.toml"; do
      [[ ! -e "$f" ]] || fail "cargo would use the settings in $f. Set TMPDIR to a folder that is not below it"
    done
  done
}

# Runs a build with nothing of this Mac's settings: no variables, no configuration of cargo or npm. <folder> is new, and what the
# compilers write about it into a program is "/build". DYLD_FALLBACK_LIBRARY_PATH is what rustup sets: without it Rust only warns that
# it cannot take the debug entries out, and they name folders.
# <folder> <folder with Rust's programs> <command...>. The command can begin with variables.
clean() {
  local w="$1" rust="$2"; shift 2
  mkdir -p "$w/home" "$w/tmp" "$w/bin"
  env -i HOME="$w/home" TMPDIR="$w/tmp" CARGO_HOME="$w/cargo" PATH="$w/bin:$rust:/usr/bin:/bin:/usr/sbin:/sbin" \
    DYLD_FALLBACK_LIBRARY_PATH="${rust%/bin}/lib" LANG=en_US.UTF-8 CI=1 NUXT_TELEMETRY_DISABLED=1 CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$w=/build" \
    CFLAGS="-ffile-prefix-map=$w=/build" "$@"
}

# Shows the end of the log if it goes wrong.
quietly() { local log="$1"; shift; "$@" > "$log" 2>&1 || { tail -n 40 "$log" >&2; return 1; }; } # <log> <command...>

# Puts exactly this Node and pnpm into the work folder's bin. Installs neither.
web_programs() { # <work folder> <folder with Rust's programs> <node> <pnpm>
  local w="$1" node="$HOME/.nvm/versions/node/v$3/bin/node"
  [[ -x "$node" ]] || node="$(command -v node || true)"
  [[ -n "$node" && "$("$node" --version)" == "v$3" ]] || fail "Node $3 is not installed"
  # From version 10, pnpm runs install scripts only of the packages that a project allows.
  [[ "${4%%.*}" -ge 10 ]] || fail "pnpm $4 would run the install scripts of every package"
  mkdir -p "$w/bin"
  ln -sf "$node" "$w/bin/node"
  printf '#!/bin/sh\nCOREPACK_HOME=%q COREPACK_ENABLE_NETWORK=0 exec %q %q pnpm@%s "$@"\n' \
    "${COREPACK_HOME:-$HOME/.cache/node/corepack}" "$node" "$(dirname "$node")/corepack" "$4" > "$w/bin/pnpm"
  chmod +x "$w/bin/pnpm"
  [[ "$(cd "$w" && clean "$w" "$2" pnpm --version 2>/dev/null)" == "$4" ]] \
    || fail "pnpm $4 is not here. To get it: corepack prepare pnpm@$4"
}

# Builds the pages of a tool, before the tool itself, which takes them in. <packages> gets a list of what is in them.
dashboard() { # <work folder> <folder with Rust's programs> <tool> <its folder> <node> <pnpm> <packages>
  local w="$1" rust="$2"
  web_programs "$w" "$rust" "$5" "$6"
  # Nuxt also reads the settings in the home folder, which is this build's own.
  cp "$(dirname "${BASH_SOURCE[0]}")/pages-of.mjs" "$w/pages-of.mjs"
  mkdir -p "$w/home"; echo "modules[]=$w/pages-of.mjs" > "$w/home/.nuxtrc"
  # If nobody fills it, the notices say so.
  : > "$7"
  (cd "$4/web" && quietly "$w/log" clean "$w" "$rust" MILLRYTE_PACKAGES=/dev/null pnpm install --frozen-lockfile \
    && quietly "$w/log" clean "$w" "$rust" MILLRYTE_PACKAGES="$7" pnpm run generate) || fail "$3: its dashboard cannot be built"
  [[ -s "$4/web/.output/public/index.html" ]] || fail "$3: there is no dashboard after building it"
}

# Whether every file of the dashboard is in the program, byte for byte. Both programs also build without one, and say nothing.
dashboard_in() { # <program> <folder>
  find "$2" -type f -print0 | perl -0ne '
    BEGIN { $program = shift; local $/; open my $f, "<:raw", $program or die; $all = <$f> }
    chomp; local $/; open my $f, "<:raw", $_ or die; my $one = <$f> // "";
    if (index($all, $one) < 0) { print STDERR "not in it: $_\n"; $bad = 1 } END { exit($bad // 0) }' "$1"
}

# Says why a release may not be given to others. Nothing if it may. Fails if it does not say either.
not_for_others() { # <built-from.json>
  local n i; n="$(field "$1" not_for_others)" && [[ "$n" =~ ^[0-9]+$ ]] || fail "$1 does not say whether it may be given to others"
  [[ $n == 0 ]] || echo "This app may not be given to others, only used on our own Macs:"
  for ((i = 0; i < n; i++)); do echo "  $(field "$1" "not_for_others.$i")"; done
}

# Only here can everybody read a tool. An address of another kind, such as ssh, would be read with the keys of this Mac.
FOR_EVERYBODY=https://github.com/

# Whether somebody without an account can read this commit, on the main branch. GitHub also hands out commits of proposals and of other
# people's copies, so it is not enough that it knows one. Asked without anything of this Mac: no variables, no stored sign-in, and no
# settings of git, which can point to a copy. No answer is a no, and so is being sent somewhere else.
everybody_reads() ( # <repository> <commit>
  [[ "$1" == "$FOR_EVERYBODY"* && "$2" =~ ^[0-9a-f]{40}$ ]] || exit 1
  at="$(new_folder)" || exit 1
  trap 'rm -rf "$at"' EXIT
  nobody() {
    env -i PATH=/usr/bin:/bin HOME="$at" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_NOSYSTEM=1 \
      GIT_TERMINAL_PROMPT=0 GIT_ASKPASS=/usr/bin/false GIT_ALLOW_PROTOCOL="${FOR_EVERYBODY%%:*}" git -c credential.helper= -c http.followRedirects=false "$@" >/dev/null 2>&1
  }
  nobody init -q --bare --template= "$at/repo" && nobody -C "$at/repo" fetch -q --no-tags "$1" HEAD \
    && nobody -C "$at/repo" merge-base --is-ancestor "$2" FETCH_HEAD
)

# Says which tools keep a version from being given to others, whatever their licences are. Nothing if there is none.
not_public() { # <list>
  local n i name commit from; n="$(field "$1" tools)" && [[ "$n" =~ ^[1-9][0-9]*$ ]] || fail "$1 has no tools"
  for ((i = 0; i < n; i++)); do
    name="$(field "$1" "tools.$i.name")" && commit="$(field "$1" "tools.$i.commit")" && from="$(field "$1" "tools.$i.repository")" \
      || fail "tool $i needs a name, a commit and a repository"
    everybody_reads "$from" "$commit" || echo "  $name: not everybody can read $commit on the main branch of $from"
  done
}

# The commit has the list, so this can only differ if somebody made the app in another way.
same_tools() { # <list> <built-from.json>
  local n i what is; n="$(field "$1" tools)" || fail "$1 has no tools"
  [[ "$(field "$2" tools)" == "$n" ]] || fail "it has other tools than the list"
  for ((i = 0; i < n; i++)); do
    for what in name version commit repository; do
      is="$(field "$1" "tools.$i.$what")" && [[ "$(field "$2" "tools.$i.$what")" == "$is" ]] || fail "it has other tools than the list"
    done
  done
}

# The signature of Deverge's own app.
# shellcheck disable=SC2034
OURS='anchor apple generic and identifier "au.com.deverge.millryte" and certificate 1[field.1.2.840.113635.100.6.2.6] exists
 and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "X5QKPRCC72"'

# Which libraries a program is made of, for scripts/notices.pl: in <to>.metadata and <to>.tree. Without those that only take part in
# the build, and all features that any program of the same repository asks for. It fetches the
# few that only tests need: cargo wants to have all of the lock file.
inside() { # <folder of the program> <to> <command that runs cargo...>
  local at="$1" to="$2" on; shift 2
  on="$(uname -m)"; on="${on/arm64/aarch64}-apple-darwin"
  (cd "$at" && "$@" cargo metadata -q --format-version 1 --locked --filter-platform "$on" > "$to.metadata" \
    && "$@" cargo tree -q --locked --workspace -e normal,no-proc-macro --target "$on" --prefix none --no-dedupe --format '{p}' \
    | sed '/^$/d' | sort -u > "$to.tree") && [[ -s "$to.tree" ]] || fail "cargo does not say what is in ${to##*/}"
}

# The folder with exactly this version of Rust. Never installs one.
rust_folder() { # <version>
  local arch; arch="$(uname -m)"; [[ "$arch" == arm64 ]] && arch=aarch64
  local at="${RUSTUP_HOME:-$HOME/.rustup}/toolchains/$1-$arch-apple-darwin/bin"
  [[ -x "$at/cargo" && "$("$at/rustc" --version | cut -d' ' -f2)" == "$1" ]] || fail "Rust $1 is not installed"
  echo "$at"
}

# No path of this Mac and no name of its user in anything that is given out, or in the name of a file.
no_traces() { # <folder> [<work folder>]
  local what who names found; who="$(id -un)"
  names="$(cd "$1" && find .)" || fail "$1 cannot be searched"
  # The user of GitHub's Macs has a name that is also a word.
  [[ "$who" != runner ]] || who="/Users/runner"
  for what in "$HOME" "$who" ${2:+"$2"}; do
    found=0; LC_ALL=C grep -rlaiF -- "$what" "$1" >&2 || found=$?
    [[ $found != 0 ]] || fail "these files name a folder or the user of this Mac"
    # 1 is "nothing found". Anything else is a file that it could not read.
    [[ $found == 1 ]] || fail "$1 cannot be searched"
    ! LC_ALL=C grep -iF -- "$what" <<< "$names" >&2 || fail "the names of these files have a folder or the user of this Mac in them"
  done
}
