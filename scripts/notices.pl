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

my $PACKED = ($0 =~ s{[^/]*$}{}r) . "../resources/packed";
my ($from, $rust, $to) = @ARGV;
@ARGV == 3 or die "see the top of this file\n";
my (@why, %all, @own);
sub slurp { my ($f) = @_; open my $h, "<:raw", $f or die "$f: $!\n"; local $/; my $t = <$h>; $t // "" }
sub text { my $t = slurp(shift); utf8::decode($t) or utf8::upgrade($t); $t =~ s/\r\n?/\n/g; $t =~ s/\A\x{feff}?\s*\n//; $t =~ s/\s+\z/\n/; $t }
sub json { decode_json(slurp(shift)) }

# What can be chosen of an expression such as "(MIT OR Apache-2.0) AND Unicode-3.0", the best first: a list of lists. Nothing of it if
# no choice fits, or if it cannot be read.
sub choices {
  my ($text, $also) = ($_[0] =~ s{/}{ OR }gr, $_[1] // "");
  my @words = $text =~ /[()]|[^\s()]+/g;
  my ($any, $all, $one);
  $one = sub {
    my $name = sub { my $w = shift @words // die "it ends too early\n"; $w =~ /^[\w.+-]+$/ && $w !~ /^(AND|OR|WITH)$/ or die "no licence: $w\n"; $w };
    if (@words && $words[0] eq "(") { shift @words; my $r = $any->(); (shift @words // "") eq ")" or die "no end\n"; return $r }
    my $w = $name->();
    # With an exception it is another licence, and none of those fits.
    if (@words && $words[0] eq "WITH") { shift @words; $name->(); return [] }
    return $FITS{$w} || $w eq $also ? [[$w]] : [];
  };
  $all = sub {
    my $r = $one->();
    while (@words && $words[0] eq "AND") {
      shift @words; my $more = $one->();
      $r = [map { my $a = $_; map { [@$a, @$_] } @$more } @$r];
    }
    return $r;
  };
  $any = sub {
    my $r = $all->();
    while (@words && $words[0] eq "OR") { shift @words; $r = [@$r, @{$all->()}] }
    return $r;
  };
  my $r = eval { $any->() };
  return () if !$r || @words;
  my %rank; @rank{@BEST} = 0 .. $#BEST;
  my $rank = sub { my $c = shift; @$c == 1 ? $rank{$c->[0]} // 50 : 99 };
  return sort { $rank->($a) <=> $rank->($b) } @$r;
}

# Words that only the text of this licence has. A file can be called LICENSE and hold something else.
my $FREE = "permission is hereby granted free of charge to any person obtaining a copy";
my $AGAIN = "redistributions in binary form must reproduce the above copyright";
my %WORDS = (
  "MIT" => [$FREE, "the above copyright notice and this permission notice"],
  "MIT-0" => [$FREE],
  "Apache-2.0" => ["apache license version 2 0 january 2004", "terms and conditions for use reproduction and distribution"],
  "ISC" => ["for any purpose with or without fee is hereby granted"],
  "BSD-2-Clause" => [$AGAIN],
  "BSD-3-Clause" => [$AGAIN, "endorse or promote products derived from"],
  "Zlib" => ["this software is provided as is without any express or implied warranty", "altered source versions must be plainly marked"],
  "Unicode-3.0" => ["unicode license v3"],
  "Unlicense" => ["this is free and unencumbered software released into the public domain"],
  "OFL-1.1" => ["sil open font license version 1 1", "permission conditions"],
  "EPL-2.0" => ["eclipse public license v 2 0", "requirements"],
);
sub has { # <licence> <texts...>
  my $l = shift; my $w = $WORDS{$l} or die "the words of $l are missing here\n";
  for (@_) {
    my $t = lc =~ s/'//gr =~ s/[^a-z0-9]+/ /gr;
    return 1 unless grep { index($t, $_) < 0 } @$w;
  }
  return 0;
}

# The files with licences and notices.
sub files {
  my ($at, $deep) = @_;
  my (@found, @look); @look = ("");
  while (defined(my $d = shift @look)) {
    opendir my $h, "$at/$d" or die "$at/$d: $!\n";
    for (sort readdir $h) {
      next if /^\./;
      if (-d "$at/$d$_") { push @look, "$d$_/" if $deep && !/^(tests?|examples|node_modules|sqlcipher)$/ }
      elsif (/(^|[-_.])((un)?licen[cs]es?|copying|copyright|notices?|third[-_.]?party\w*)([-_.]|$)/i && !/\.(rs|js|mjs|cjs|ts|map|yml|yaml|json|html)$/i) { push @found, "$d$_" }
    }
  }
  return @found;
}
# Is it only about a licence that we do not use?
sub other {
  my ($file, @used) = @_;
  my %named = ("apache" => "Apache-2.0", "mit" => "MIT", "zlib" => "Zlib", "unlicense" => "Unlicense", "mpl" => "MPL-2.0",
    "boost" => "BSL-1.0", "bsd" => "BSD");
  for my $n (keys %named) { return 1 if $file =~ m{(^|[-_./])$n([-_.]|$)}i && !grep { index($_, $named{$n}) == 0 } @used }
  return 0;
}

sub library {
  my ($kind, $name, $version, $licence, $at, $by, $in, $deep, $source) = @_;
  my %file = map { $_ => text("$at/$_") } files($at, $deep);
  my @file = sort keys %file;
  # The same name and version can still be something else in another tool, such as a changed copy.
  my $l = $all{join "\0", $kind, $name, $version, $licence // "", $source // "", map { $file{$_} } @file} //=
    { kind => $kind, name => $name, version => $version, in => {}, source => $source };
  $l->{in}{$in} = 1;
  return if $l->{texts};
  my $who = $version eq "" ? $name : "$name $version";
  # khroma, for one, says so only in its text.
  $licence = "MIT" if !$licence && has("MIT", values %file);
  $licence //= "none";
  my @choices = choices($licence, $DECIDED{$name});
  if (!@choices) {
    push @why, "$who has a licence that nobody has decided on yet: $licence";
    @$l{qw(used texts)} = ($licence, [map { $file{$_} } @file]);
    return;
  }
  # Rather one whose text is there.
  my ($used) = ((grep { my $c = $_; !grep { !has($_, values %file) } @$c } @choices), $choices[0]);
  $l->{used} = join " and ", @$used;
  if (my @must = grep { $SOURCE{$_} } @$used) {
    if (($source // "") =~ m{^https://[\w./-]+$}) { $l->{more} = join " ", map { $SOURCE{$_}->($l) } @must }
    else { push @why, "$who does not say where its source is, and its licence asks for that" }
  }
  my @texts = map { $file{$_} } grep { !other($_, @$used) } @file;
  my @missing = grep { !has($_, @texts) } @$used;
  if ("@missing" eq "MIT" && !grep { !/(^|[-_.])(notices?|third[-_.]?party\w*)([-_.]|$)/i } @file) {
    # Some packages have no such file at all. The licence is the same for all but the names.
    my $names = @$by ? join(", ", map { s/\s*<[^>]*>//r } @$by) : "the authors of $name";
    push @texts, mit($names); @missing = ();
  }
  push @why, "$who comes without the text of its licence: $_" for @missing;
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
  my ($used) = grep { my $c = $_; !grep { !has($_, @texts) } @$c } choices($own->{license} // "");
  push @why, "$program has no licence yet" unless $used;
  push @own, { name => $program, version => $own->{version}, used => $used ? join(" and ", @$used) : "none yet", texts => \@texts };
  my $n = 0;
  for my $p (@{$m->{packages}}) {
    next unless $tree{"$p->{name} v$p->{version}"};
    $n++;
    my $at = $p->{manifest_path} =~ s{/[^/]*$}{}r;
    # In the repository itself: a part of the program, or a library that somebody copied into it. A part has the program's licence and
    # no text with other words.
    next if !$p->{source} && ($p->{license} // "") eq ($own->{license} // "")
      && ($at eq $root || !grep { my $t = text("$at/$_"); !grep { $_ eq $t } @texts } files($at, 1));
    library("Rust", $p->{name}, $p->{version}, $p->{license}, $at, $p->{authors}, $program, 1);
  }
  # So that a changed form of cargo's answer cannot make the list shorter.
  my $listed = () = do { open my $h, "<", "$from/$program.tree" or die; <$h> };
  $n == $listed or die "$program: cargo names $listed packages, and $n were found\n";
}
@own or die "there is no program in $from\n";

for my $f (sort glob "$from/*.packages") {
  my ($program) = $f =~ m{([^/]+)\.packages$};
  my $w = eval { json($f) };
  if (!$w) { push @why, "nobody knows which libraries are in the dashboard of $program"; next }
  push @why, "nobody knows whose this is, in the dashboard of $program: " . s/\0//r for @{$w->{unknown}};
  ref $w->{packed} eq "ARRAY" or die "$program.packages has no list of what is packed into others\n";
  my %there = map { my $p = json("$_/package.json"); ("$p->{name}\0$p->{version}" => 1, "$p->{name}\0" => 1) } @{$w->{packages}};
  my @packed;
  for my $p (grep { !$there{"$_->{name}\0$_->{version}"} } @{$w->{packed}}) {
    my $folder = $p->{name} =~ s{/}{+}r . ($p->{version} eq "" ? "" : "@" . $p->{version});
    $folder =~ /^[\w.@+-]+$/ && $folder !~ /^\./ or die "$program.packages: a strange name\n";
    if (-f "$PACKED/$folder/package.json") { push @packed, "$PACKED/$folder" }
    else { push @why, "$folder is packed into a library in the dashboard of $program, and its licence is not in resources/packed" }
  }
  for my $at (@{$w->{packages}}, @packed) {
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
