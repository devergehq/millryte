#!/usr/bin/env bash
# Whether a tool's pages can change exactly what resources/mac-commands.txt lists for it: scripts/check-pages.sh <tool> <its folder>
#
# A tool writes down every such change in docs/page-changes.txt, one `METHOD /path` on a line, and a test of its own keeps that file
# true. A change that is not on our list would be refused on a joined Mac, and only there, so nobody would notice before a release.
# What a part in braces is called does not count: {id} and {seq} are the same.
set -euo pipefail
[[ $# == 2 ]] || { sed -n '2p' "$0" >&2; exit 64; }
OURS="$(cd "$(dirname "$0")/.." && pwd)/resources/mac-commands.txt" THEIRS="$2/docs/page-changes.txt"
[[ -f "$THEIRS" ]] || { echo "$1: docs/page-changes.txt is missing in this commit" >&2; exit 1; }
awk -v tool="$1" '
  function same(line) { gsub(/\{[^{}\/]*\}/, "{}", line); return line }
  # By its name, and not by counting lines: if our list were empty, the file of the tool would be taken for it.
  FILENAME == ARGV[1] { if (($1 == "free" || $1 == "sign-off") && $2 == tool) ours[same($3 " " $4)] = $3 " " $4; next }
  $0 != "" { theirs[same($0)] = 1; if (!(same($0) in ours)) { bad = 1; print tool ": " $0 " is not in resources/mac-commands.txt" } }
  END {
    for (one in ours) if (!(one in theirs)) { bad = 1; print tool ": resources/mac-commands.txt has " ours[one] ", and the tool does not" }
    exit bad
  }' "$OURS" "$THEIRS" >&2
