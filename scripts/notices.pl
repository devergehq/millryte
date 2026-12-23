#!/usr/bin/perl
# Writes the page with the licences and notices of everything inside a release.
#
#   scripts/notices.pl <folder with what is inside> <Rust's own notices> <Contents/Resources>
#
# The folder is made by `inside` of scripts/release-lib.sh and by scripts/build-tools.sh: for each program <name>.metadata and
# <name>.tree of cargo, and <name>.packages of its dashboard. It writes Licences.html and Licences-Rust.html, and prints as JSON
# why the app may not be given to others, one reason for each thing that is missing. An empty list means that it may.
use strict;
use warnings;
use JSON::PP;

# What fits into an app under Apache 2.0 with nothing more than its text. Everything else needs a decision by a person first.
my %FITS = map { $_ => 1 } qw(MIT MIT-0 Apache-2.0 ISC BSD-2-Clause BSD-3-Clause Zlib Unicode-3.0 Unlicense OFL-1.1);
# Decided by the maintainer on 24 December 2026: this one stays, although its licence asks for more than its text. We have to say that its
# source is there under the same licence, and where. Our own terms may not limit that.
my %DECIDED = ("elkjs" => "EPL-2.0");
my %SOURCE = ("EPL-2.0" => sub { my $l = shift; "Its source code is available under the Eclipse Public License 2.0 at <a href=\"$l->{source}\">$l->{source}</a>. "
  . "Nothing in the terms of Millryte limits your rights to that source code. Its authors give no warranty and are not liable for it." });
# Which one we take when a library leaves the choice.
my @BEST = qw(MIT Apache-2.0 ISC BSD-3-Clause BSD-2-Clause Zlib);
my %TITLE = ("millryte" => "Millryte", "drafting-desk" => "Drafting Desk", "review-desk" => "Review Desk", "floor" => "The Floor",
  "rulebook" => "The rulebook");

my ($from, $rust, $to) = @ARGV;
@ARGV == 3 or die "see the top of this file\n";
my (@why, %all, @own);
sub slurp { my ($f) = @_; open my $h, "<:raw", $f or die "$f: $!\n"; local $/; my $t = <$h>; $t // "" }
sub text { my $t = slurp(shift); utf8::decode($t) or utf8::upgrade($t); $t =~ s/\r\n?/\n/g; $t =~ s/\A\x{feff}?\s*\n//; $t =~ s/\s+\z/\n/; $t }
sub json { decode_json(slurp(shift)) }

# The licences that we use of an expression such as "(MIT OR Apache-2.0) AND Unicode-3.0", or nothing if it does not fit.
sub choose {
  my $also = $_[1] // "";
  my @words = ($_[0] =~ s{/}{ OR }gr) =~ /[()]|[^\s()]+/g;
  my ($any, $all, $one);
  $one = sub {
    my $w = shift @words // return;
    if ($w eq "(") { my $r = $any->(); return unless @words && shift @words eq ")"; return $r }
    return $FITS{$w} || $w eq $also ? [$w] : undef;
  };
  $all = sub {
    my @r = ($one->());
    while (@words && $words[0] eq "AND") { shift @words; push @r, $one->() }
    return (grep { !$_ } @r) ? undef : [map { @$_ } @r];
  };
  $any = sub {
    my @r = ($all->());
    while (@words && $words[0] eq "OR") { shift @words; push @r, $all->() }
    @r = grep { $_ } @r;
    for my $best (@BEST) { for (@r) { return $_ if @$_ == 1 && $_->[0] eq $best } }
    return $r[0];
  };
  my $r = $any->();
  return @words ? undef : $r;
}

# The files with licences and notices, without those for a licence that we do not use.
sub files {
  my ($at, $deep, @used) = @_;
  my @found;
  my @look = ("");
  while (defined(my $d = shift @look)) {
    opendir my $h, "$at/$d" or die "$at/$d: $!\n";
    for (sort readdir $h) {
      next if /^\./;
      if (-d "$at/$d$_") { push @look, "$d$_/" if $deep && !/^(tests?|examples|node_modules|sqlcipher)$/ }
      elsif (/^(licen[cs]e|copying|copyright|notice|unlicense)/i && !/\.(rs|js|mjs|ts|yml|json|html)$/) { push @found, "$d$_" }
    }
  }
  my %named = ("apache" => "Apache-2.0", "mit" => "MIT", "zlib" => "Zlib", "unlicense" => "Unlicense", "mpl" => "MPL-2.0",
    "boost" => "BSL-1.0", "bsd" => "BSD");
  my @use = grep {
    my $f = lc; my $not = 0;
    for my $n (keys %named) { $not = 1 if $f =~ /(^|[-_.])$n/ && !grep { index($_, $named{$n}) == 0 } @used }
    !$not;
  } @found;
  return @use ? @use : @found;
}

sub library {
  my ($kind, $name, $version, $licence, $at, $by, $in, $deep, $source) = @_;
  # The same name and version can still be something else in another tool, such as a changed copy.
  my $l = $all{join "\0", $kind, $name, $version, $licence // "", $source // "", map { text("$at/$_") } files($at, $deep)} //= { kind => $kind, name => $name, version => $version, at => $at, in => {} };
  $l->{in}{$in} = 1;
  return if $l->{texts};
  my @found = files($at, $deep);
  # khroma, for one, says so only in its text.
  $licence = "MIT" if !$licence && grep { text("$at/$_") =~ /\A(The )?MIT License.*Permission is hereby granted, free of charge/s } @found;
  $l->{licence} = $licence // "none";
  my $used = $licence && choose($licence, $DECIDED{$name});
  $l->{source} = $source;
  $l->{used} = $used ? join(" and ", @$used) : $l->{licence};
  push @why, "$name $version has a licence that nobody has decided on yet: $l->{licence}" unless $used;
  if (my @must = grep { $SOURCE{$_} } @{$used || []}) {
    if (($source // "") =~ m{^https://[\w./-]+$}) { $l->{more} = join " ", map { $SOURCE{$_}->($l) } @must }
    else { push @why, "$name $version does not say where its source is, and its licence asks for that" }
  }
  my @texts = map { text("$at/$_") } files($at, $deep, $used ? @$used : ());
  if (!@texts && $used && "@$used" eq "MIT") {
    # Some packages leave the text out. The licence is the same for all but the names.
    my $who = @$by ? join(", ", map { s/\s*<[^>]*>//r } @$by) : "the authors of $name";
    @texts = (mit($who));
  } elsif (!@texts) {
    push @why, "$name $version comes without the text of its licence";
  }
  $l->{texts} = \@texts;
}

sub mit { my $t = text(($0 =~ s{[^/]*$}{}r) . "../resources/MIT.txt"); my $who = shift; $t =~ s/<who>/$who/; $t }

for my $f (sort glob "$from/*.metadata") {
  my ($program) = $f =~ m{([^/]+)\.metadata$};
  my $m = json($f);
  my %tree = map { chomp; s/ \(.*//r => 1 } do { open my $h, "<", "$from/$program.tree" or die "$program.tree: $!\n"; <$h> };
  my ($own) = grep { my $p = $_; !$p->{source} && grep { $_->{name} eq ($program eq "millryte" ? "millryte-app" : $program)
    && grep { $_ eq "bin" } @{$_->{kind}} } @{$p->{targets}} } @{$m->{packages}};
  $own or die "$program is not in $f\n";
  my $root = $m->{workspace_root};
  my @texts = map { text("$root/$_") } files($root, 0);
  my $used = $own->{license} && choose($own->{license});
  push @why, "$program has no licence yet" unless $used && @texts;
  push @own, { name => $program, version => $own->{version}, used => $used ? "@$used" : "none yet", texts => \@texts };
  my $n = 0;
  for my $p (@{$m->{packages}}) {
    next unless $p->{source} && $tree{"$p->{name} v$p->{version}"};
    $n++;
    library("Rust", $p->{name}, $p->{version}, $p->{license}, $p->{manifest_path} =~ s{/[^/]*$}{}r, $p->{authors}, $program, 1);
  }
  # So that a changed form of cargo's answer cannot make the list shorter.
  my $listed = grep { !m{ \(/} } do { open my $h, "<", "$from/$program.tree" or die; <$h> };
  $n == $listed or die "$program: cargo names $listed libraries, and $n were found\n";
}
@own or die "there is no program in $from\n";

for my $f (sort glob "$from/*.packages") {
  my ($program) = $f =~ m{([^/]+)\.packages$};
  my $w = eval { json($f) };
  if (!$w) { push @why, "nobody knows which libraries are in the dashboard of $program"; next }
  push @why, "nobody knows whose this is, in the dashboard of $program: " . s/\0//r for @{$w->{unknown}};
  for my $at (@{$w->{packages}}) {
    my $p = json("$at/package.json");
    my $l = $p->{license} // ($p->{licenses} && join " OR ", map { $_->{type} } @{$p->{licenses}});
    $l = $l->{type} if ref $l;
    my $a = $p->{author}; $a = $a->{name} if ref $a;
    my $r = $p->{repository}; $r = $r->{url} if ref $r;
    library("web", $p->{name}, $p->{version}, $l, $at, [$a // ()], $program, 0, ($r // "") =~ s{^git\+}{}r =~ s{\.git$}{}r);
  }
}

sub html { my $t = shift; $t =~ s/&/&amp;/g; $t =~ s/</&lt;/g; $t =~ s/>/&gt;/g; $t }
my (%text, @text);
sub ref_to { join " ", map { my $t = $_; $text{$t} //= do { push @text, $t; scalar @text }; "<a href=\"#t$text{$t}\">text $text{$t}</a>" } @_ }
my $title = sub { $TITLE{$_[0]} // $_[0] };

my $programs = join "", map { "<tr><td>" . html($title->($_->{name})) . "<td>$_->{version}<td>" . html($_->{used}) . "<td>" . ref_to(@{$_->{texts}}) . "\n" }
  sort { ($a->{name} ne "millryte") <=> ($b->{name} ne "millryte") || $a->{name} cmp $b->{name} } @own;
my $libraries = join "", map {
  "<tr><td>" . html($_->{name}) . "<td>" . html($_->{version}) . "<td>" . html($_->{used}) . ($_->{more} ? "<br>$_->{more}" : "") . "<td>" . join(", ", map { html($title->($_)) } sort keys %{$_->{in}})
    . "<td>" . ref_to(@{$_->{texts}}) . "\n" } sort { lc $a->{name} cmp lc $b->{name} || $a->{version} cmp $b->{version} } values %all;
my $sqlite = (grep { $_->{name} eq "libsqlite3-sys" } values %all) ? "<p>SQLite is inside, too. Its authors have given it to everybody: it is in the public domain.</p>" : "";
my $not = @why ? "<div class=\"not\"><b>This copy of Millryte may not be given to others.</b> Something is missing for that:<ul>"
  . join("", map { "<li>" . html($_) } @why) . "</ul></div>" : "";
my $n = keys %all;
my $texts = join "", map { "<details id=\"t" . ($_ + 1) . "\"><summary>Text " . ($_ + 1) . "</summary><pre>" . html($text[$_]) . "</pre></details>\n" } 0 .. $#text;
open my $out, ">:utf8", "$to/Licences.html" or die "$to: $!\n";
print $out <<"H";
<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Millryte: licences</title>
<style>
:root { color-scheme: light dark } body { font: 15px/1.5 -apple-system, sans-serif; max-width: 60rem; margin: 2rem auto; padding: 0 1rem }
table { border-collapse: collapse; width: 100% } th, td { text-align: left; vertical-align: top; padding: .3rem .8rem .3rem 0; border-bottom: 1px solid #8884 }
pre { white-space: pre-wrap; font-size: 12px } .not { border: 2px solid #c60; border-radius: 6px; padding: .8rem 1rem; margin: 1rem 0 }
details { border-bottom: 1px solid #8884; padding: .3rem 0 } summary { cursor: pointer }
</style></head><body>
<h1>Licences</h1>
$not
<h2>Millryte and its tools</h2>
<table><tr><th>Program<th>Version<th>Licence<th>Text
$programs</table>
<h2>The $n libraries inside</h2>
<p>If a library leaves the choice of a licence, this is the one that we use.</p>
<table><tr><th>Library<th>Version<th>Licence<th>Used in<th>Text
$libraries</table>
$sqlite
<p>The programs are written in Rust. Its standard library is in each of them: <a href="Licences-Rust.html">Rust's own notices</a>.</p>
<h2>The texts</h2>
$texts
<script>
// A link to a closed text opens it.
const open = () => { const d = document.getElementById(location.hash.slice(1)); if (d) { d.open = true; d.scrollIntoView() } }
addEventListener("hashchange", open); open()
</script>
</body></html>
H
close $out or die "$to: $!\n";
open $out, ">:raw", "$to/Licences-Rust.html" or die "$to: $!\n";
print $out slurp($rust);
close $out or die "$to: $!\n";
print JSON::PP->new->ascii->encode(\@why), "\n";
