#!/usr/bin/perl
# Which changed files wait for the maintainer's yes: those on .github/waits.txt.
#
#   scripts/waits.pl [<from> <to>]     without them: from where this branch left origin/main to its last commit
#
# It ends with 0 if none does, with 10 if one does, and with something else if it cannot tell. Then it waits, too.
#
# A change could change this file as well. So before a merge, the one that is on main counts:
#   git show origin/main:scripts/waits.pl | perl - "$(git merge-base origin/main <commit>)" <commit>
use strict;
use warnings;
use File::Temp qw(tempdir);
use JSON::PP;

my $LIST = ".github/waits.txt";
my $TOOLS = "resources/tools.json";
$ENV{GIT_TERMINAL_PROMPT} = 0;

# What git prints. Undefined if it fails.
sub git {
  my ($at, @args) = @_;
  open my $h, "-|", "git", "-C", $at, @args or die "git: $!\n";
  local $/; my $out = <$h>;
  return close($h) ? $out // "" : undef;
}
sub must { git(@_) // die "waits.pl: git cannot answer: @_[1 .. $#_]\n" }
# A file of a commit. Undefined if it is not there.
sub file {
  my ($at, $commit, $path) = @_;
  return must($at, "ls-tree", $commit, "--", $path) eq "" ? undef : must($at, "show", "$commit:$path");
}
sub list { my $t = file(@_, $LIST); defined $t ? [grep { /\S/ && !/^#/ } split /\n/, $t] : undef }

# Without the version of the program itself, which every release raises.
sub without_version {
  my ($path, $t) = @_;
  return "" unless defined $t;
  if ($path =~ /Cargo\.toml$/) { $t =~ s/^(\[(?:workspace\.)?package\]\n(?:(?!\[).*\n)*?)version = .*\n/$1/mg }
  elsif ($path =~ /Cargo\.lock$/) { $t = join "\n\n", map { /^source = /m ? $_ : s/^version = "[^"]*"$//mr } split /\n\n/, $t }
  return $t;
}

# Whether a file is on a list. The last line that fits decides.
sub on {
  my ($f, $lines) = @_;
  my $on = $f eq $LIST;
  for (@$lines) {
    my ($not, $anywhere, $path) = m{^(!?)(\*/)?(.+)$};
    my $end = $path =~ m{/$} ? "" : "\\z";
    $on = !$not if $f =~ ($anywhere ? qr{(?:^|/)\Q$path\E$end} : qr{^\Q$path\E$end});
  }
  return $on || $f eq $LIST;
}

# The listed files that differ. Both lists count, so taking a file off does not let it through.
sub waits {
  my ($at, $from, $to) = @_;
  my ($old, $new) = map { list($at, $_) } $from, $to;
  return unless $old || $new;
  my @changed = split /\0/, must($at, "diff", "--no-renames", "--name-only", "-z", $from, $to);
  my @found;
  for my $f (@changed) {
    next unless on($f, $old || []) || on($f, $new || []);
    next if $f =~ /(^|\/)Cargo\.(toml|lock)$/ && without_version($f, file($at, $from, $f)) eq without_version($f, file($at, $to, $f));
    push @found, $f;
  }
  return \@found;
}

# Why the tools of the new list wait.
sub tools {
  my ($at, $from, $to) = @_;
  my ($was, $is) = map { file($at, $_, $TOOLS) } $from, $to;
  return () if ($was // "") eq ($is // "");
  my ($old, $new) = map { my $t = $_; eval { decode_json($t)->{tools} } } $was, $is;
  return ("$TOOLS: it cannot be read") unless ref $old eq "ARRAY" && ref $new eq "ARRAY";
  my $json = JSON::PP->new->canonical;
  my %old = map { $_->{name} => $_ } @$old;
  my @why;
  for my $t (@$new) {
    my $o = delete $old{$t->{name}};
    if (!$o) { push @why, "$TOOLS: $t->{name} is new"; next }
    my ($a, $b) = map { my %rest = %$_; delete @rest{qw(version commit)}; $json->encode(\%rest) } $o, $t;
    push @why, "$TOOLS: where $t->{name} comes from, or what builds it" if $a ne $b;
    next if $o->{commit} eq $t->{commit};
    if (grep { !/^[0-9a-f]{40}$/ } $o->{commit}, $t->{commit}) { push @why, "$TOOLS: $t->{name} has no full commit"; next }
    my $copy = tempdir(CLEANUP => 1);
    must($copy, "init", "-q", "--bare");
    if (!defined git($copy, "fetch", "-q", "--", $o->{repository}, $t->{commit})) {
      push @why, "$TOOLS: $t->{name}, whose changes cannot be seen from here"; next;
    }
    if (!defined git($copy, "merge-base", "--is-ancestor", $o->{commit}, $t->{commit})) {
      push @why, "$TOOLS: $t->{name}, whose new commit does not follow from the old one"; next;
    }
    my $found = waits($copy, $o->{commit}, $t->{commit});
    push @why, $found ? map({ "$t->{name}: $_" } @$found) : "$TOOLS: $t->{name}, which has no list of its own yet";
  }
  return @why, map { "$TOOLS: $_ is gone" } sort keys %old;
}

@ARGV == 0 || @ARGV == 2 or die "see the top of this file\n";
my $at = must(".", "rev-parse", "--show-toplevel"); chomp $at;
my ($from, $to) = @ARGV ? @ARGV : (must($at, "merge-base", "origin/main", "HEAD"), "HEAD");
chomp($from, $to);
$_ = must($at, "rev-parse", "--verify", "--end-of-options", "$_^{commit}") for $from, $to;
chomp($from, $to);
my $found = waits($at, $from, $to) or die "waits.pl: there is no $LIST\n";
my @all = (@$found, tools($at, $from, $to));
if (!@all) { print "None of the files that wait for the maintainer changed. Anything new waits for the maintainer all the same.\n"; exit 0 }
print "This waits for the maintainer's yes, because of:\n", map { "  $_\n" } @all;
exit 10;
