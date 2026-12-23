# shellcheck shell=bash
# For the scripts that make a release: bundle-mac.sh --release, build-tools.sh, notarize.sh and pack-release.sh. Not run by itself.

fail() { echo "${0##*/}: $*" >&2; exit 64; }
# macOS's own `mktemp -d` does not look at TMPDIR.
new_folder() { local at; at="$(mktemp -d "${TMPDIR:-/tmp}/millryte.XXXXXX")" && (cd "$at" && pwd -P); }
field() { plutil -extract "$2" raw "$1" 2>/dev/null; } # <file> <path>. Fails if it is not there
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

# The folder with exactly this version of Rust. Never installs one.
rust_folder() { # <version>
  local arch; arch="$(uname -m)"; [[ "$arch" == arm64 ]] && arch=aarch64
  local at="${RUSTUP_HOME:-$HOME/.rustup}/toolchains/$1-$arch-apple-darwin/bin"
  [[ -x "$at/cargo" && "$("$at/rustc" --version | cut -d' ' -f2)" == "$1" ]] || fail "Rust $1 is not installed"
  echo "$at"
}

# No path of this Mac and no name of its user in anything that is given out.
no_traces() { # <file or folder> [<work folder>]
  local what who; who="$(id -un)"
  # The user of GitHub's Macs has a name that is also a word.
  [[ "$who" != runner ]] || who="/Users/runner"
  for what in "$HOME" "$who" ${2:+"$2"}; do
    if LC_ALL=C grep -rlaiF -- "$what" "$1" >&2; then fail "these files name a folder or the user of this Mac"; fi
  done
}
