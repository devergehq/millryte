#!/bin/bash
# Runs every test, several files side by side. `cargo test` runs the same tests, one file after the other.
#
#   scripts/test.sh          on a disk in memory, where a forced write costs nothing. The update forces each step onto the disk,
#                            and a Mac does only a few hundred of those in a second.
#   scripts/test.sh --disk   on the real disk, as GitHub does
#   scripts/test.sh --changed   only what the changes since origin/main can affect, for while you work. It says what it left out.
#                               Before a pull request, run everything. `--changed HEAD` counts only what is not committed yet.
#
# No more than 40 processes run at once: see tests/budget. One run at a time in a checkout: two would share target/test-logs.
set -euo pipefail
cd "$(dirname "$0")/.."

where=memory
only=
case "${1:-}" in
  "") ;;
  --disk) where=disk ;;
  --changed) only=" " ;;
  *) sed -n '2,11s/^# \{0,1\}//p' "$0"; exit 64 ;;
esac

# The slow test files that a change can affect. The quick ones always run. A file that is not here can affect everything.
# "program" is a few tests of tests/program.rs, "whole" is all of them.
affects() {
  case "$1" in
    *.md | docs/* | LICENSE | .github/* | scripts/*) ;;
    # No test starts the menu-bar app. Its own tests are quick ones.
    src/bin/app/*) ;;
    src/bin/helper.rs) echo program ;;
    src/bin/launcher.rs | src/bin/launcher/*) echo app launcher mcp far across program ;;
    tests/service/*) echo helper program whole ;;
    tests/github/* | tests/program.rs) echo program whole ;;
    # Another folder that tests share. The line after this one would match it, too.
    tests/*/*) echo app launcher mcp far across hosts tools update helper program whole ;;
    tests/*.rs) basename "$1" .rs ;;
    # The library, too: most tests use the supervisor, which uses most of it, or start the whole app.
    src/*) echo app launcher mcp far across hosts tools update helper program ;;
    *) echo app launcher mcp far across hosts tools update helper program whole ;;
  esac
}
if [ -n "$only" ]; then
  base=$(git merge-base HEAD "${2:-origin/main}")
  changed=$({ git diff --no-renames --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u)
  for f in $changed; do only+="$(affects "$f" | tr '\n' ' ') "; done
fi
began=$SECONDS

cargo test --locked --no-run 2>&1 | tee target/test-programs.txt | grep -v Executable || true
# "tests/update.rs <program>". A build that failed names none.
sed -n 's/^ *Executable \(unittests \)\{0,1\}\([^ ]*\) (\(.*\))$/\2 \3/p' target/test-programs.txt > target/test-programs
[ -s target/test-programs ] || { echo "It does not build."; exit 1; }

# Those of the last run only.
rm -rf target/test-logs
mkdir target/test-logs
logs=$PWD/target/test-logs
# Not new_folder of release-lib.sh: the path of a socket must be short, see tests/budget.
dir=$(mktemp -d "${TMPDIR:-/tmp}/mr.XXXX")
dir=$(cd "$dir" && pwd -P)
device=
watcher=

# Ends what is still running of this run, and nothing else: each has the run's folder in its arguments or its environment, or was
# started by one that has. Without its disk, such a program would load the Mac until somebody ends it. More than once, because some
# start others again. An editor with a file of that folder open ends, too: the folder goes away. What the tests said is elsewhere.
end_programs() {
  perl -e '
    my $dir = shift;
    for (1 .. 100) {
      my (%started, @found, %seen);
      for (`/bin/ps -xEww -o pid=,ppid=,command=`) {
        my ($pid, $by, $text) = /^\s*(\d+)\s+(\d+)\s+(.*)/s or next;
        push @{$started{$by}}, $pid;
        # Not this ps: it has the folder in its environment, too, and there would always be one more.
        push @found, $pid if $by != $$ && $text =~ /\Q$dir\E(?!\w)/;
      }
      my @end;
      while (defined(my $pid = shift @found)) {
        next if $pid == $$ || $seen{$pid}++;
        push @end, $pid;
        push @found, @{$started{$pid} // []};
      }
      last if !@end;
      kill "KILL", @end;
      select undef, undef, undef, 0.05;
    }' "$dir" || true
}

clean() {
  # First the one that would do this again: by then the name may belong to somebody else's disk.
  if [ -n "$watcher" ]; then kill -KILL "$watcher" 2>/dev/null || true; fi
  end_programs
  # Only the disk that this run has made, by its own name.
  if [ -n "$device" ]; then
    hdiutil detach "$device" -force >/dev/null 2>&1 || true
  fi
  if [ $where = disk ]; then
    # A test that was stopped may have closed a folder.
    chmod -R u+rwx "${dir:?}" 2>/dev/null || true
    rm -rf "${dir:?}"
  fi
  rmdir "$dir" 2>/dev/null || true
}
trap clean EXIT
# TERM and HUP get one only for the moment below: bash would answer them once all tests have ended. Without a trap of their own it
# ends at once, and cleans.
trap 'exit 130' INT

if [ $where = memory ]; then
  # 2 GB at most. It takes only what is written.
  # Here, and only here, TERM and HUP wait: ended in between, the script would not know which disk to remove.
  trap 'exit 143' TERM HUP
  device=$(hdiutil attach -nomount ram://4194304 | awk '{print $1; exit}')
  trap - TERM HUP
fi
# Also when this script is killed.
( trap '' INT TERM HUP
  while kill -0 $$ 2>/dev/null; do sleep 1; done
  clean ) >/dev/null 2>&1 &
watcher=$!; disown
if [ $where = memory ]; then
  container=$(scripts/within.pl 60 diskutil apfs createContainer "$device" | sed -n 's/.*Created new APFS Container \(disk[0-9]*\).*/\1/p')
  volume=$(scripts/within.pl 60 diskutil apfs addVolume "$container" APFS millryte-tests -nomount | sed -n 's/.*Created new APFS Volume \(disk[0-9s]*\).*/\1/p')
  scripts/mount-disk.sh apfs "/dev/$volume" "$dir" || { echo "Or run the tests without a disk of their own: scripts/test.sh --disk" >&2; exit 1; }
fi
mkdir "$dir/t"
export ONLY="$only" MILLRYTE_TEST_DIR="$dir" TMPDIR="$dir/t/" LOGS="$logs"

# The longest first, six at a time. In Perl, because it is one process where a shell takes one for each file. Not with `&`, which would
# make the tests deaf to Ctrl-C.
sort -k1,1 target/test-programs | perl -e '
  # First, and alone: src/lib.rs takes no share of the budget for the shells that it starts. It needs a few seconds.
  my %first = ("src/lib.rs" => -1, "tests/program.rs" => 0, "tests/helper.rs" => 1, "tests/update.rs" => 2);
  my @all = map { [split] } <STDIN>;
  @all = sort { ($first{$a->[0]} // 9) <=> ($first{$b->[0]} // 9) } @all;
  my %runs; my $failed = 0; my $alone = 0;
  my $only = $ENV{ONLY};
  # Whole updates, one of each kind, for a change in src. Those that are killed at every step take minutes.
  my @few = qw(a_good_version_stays after_a_bad_version an_app_that_is_not_ours no_update_goes_on);
  my $few = $only && $only !~ / whole /;
  if ($only) {
    my %slow = map { ("tests/$_.rs" => 1) } qw(app launcher mcp far across hosts tools update helper program);
    my @out = grep { $slow{$_->[0]} && $only !~ / \Q@{[$_->[0] =~ m{([a-z]+)\.rs}]}\E / } @all;
    my %out = map { ($_->[0] => 1) } @out;
    @all = grep { !$out{$_->[0]} } @all;
    print "Left out: ", join(", ", map { $_->[0] } @out), "\n" if @out;
    print "Of tests/program.rs only: @few\n" if $few && grep { $_->[0] eq "tests/program.rs" } @all;
  }
  my $script = getppid;
  while (@all || %runs) {
    # The script was killed, and its disk is gone.
    if (getppid != $script) { kill "KILL", keys %runs; exit 1 }
    while (@all && keys %runs < 6 && !$runs{$alone}) {
      my ($name, $program) = @{shift @all};
      $name =~ s/\.rs$//; $name =~ s{^tests/}{}; $name =~ s{/}{-}g;
      my $pid = fork // die "fork: $!";
      if (!$pid) {
        open STDIN, "<", "/dev/null"; open STDOUT, ">", "$ENV{LOGS}/$name.txt"; open STDERR, ">&STDOUT";
        my @args = $few && $name eq "program" ? @few : ();
        exec $program, @args or die "$program: $!";
      }
      $runs{$pid} = [$name, time];
      $alone = $pid if $name eq "src-lib";
    }
    my $pid = waitpid -1, 1;
    if ($pid <= 0) { select undef, undef, undef, 0.1; next }
    my ($name, $began) = @{delete $runs{$pid}};
    $failed = 1 if $?;
    printf "%-7s %4d s  %s\n", $? ? "FAILED" : "ok", time - $began, $name;
    $| = 1;
  }
  exit $failed' && failed= || failed=yes

for f in "$logs"/*.txt; do
  name=$(basename "$f" .txt)
  # Also one that ended with 0.
  why=$(scripts/has-run.sh "$name" "$f") && continue
  failed=yes
  if grep -q '^test result: FAILED' "$f"; then why="== $name"; fi
  echo; echo "$why"; { grep -vE '^test .*(ok|ignored.*)$' "$f" || true; } | tail -60
done
total=$(cat "$logs"/*.txt | sed -n 's/^test result: .* \([0-9]*\) passed.*/\1/p' | awk '{s += $1} END {print s + 0}')
echo
echo "$total passed in $((SECONDS - began)) seconds, on $([ $where = memory ] && echo "a disk in memory: GitHub tests on a real one" || echo "the real disk")."
echo "What they said: $logs"
[ -z "$failed" ]
