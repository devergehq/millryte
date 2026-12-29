#!/usr/bin/perl
# What macOS says of a program that has just crashed: scripts/crash.pl <program> <began, in seconds since 1970>
# Only the reason and the functions of the thread that crashed. The rest of a report names the computer, and GitHub's logs are public.
use strict; use warnings; use JSON::PP; use File::Basename; use Sys::Hostname;
my ($program, $began) = @ARGV;
my $name = basename($program);
my $folder = "$ENV{HOME}/Library/Logs/DiagnosticReports";
my $until = time + ($ENV{CRASH_WAIT} // 30);
my %seen;
my @names = grep { length > 2 } $ENV{HOME}, (getpwuid $<)[0, 6], (split /\./, hostname)[0];
sub plain {
  my $t = shift // "";
  # First whole, because a name can have a space or end the text.
  $t =~ s{(?<!\w)\Q$_\E(?!\w)}{...}gi for @names;
  without_folders($t);
}
# For the name of a function, which comes from a program and not from this Mac: on GitHub the user is `runner`, and we have a `Runner`.
sub without_folders {
  my $t = shift // "";
  $t =~ s{/Users/[^/]*}{...}g; $t =~ s{/\S*/}{.../}g; $t =~ s/[^\x20-\x7e]/?/g;
  substr $t, 0, 200;
}
# macOS writes it some seconds late. One that it wrote for a process of the program's own can come first, so that one is not the end.
while (1) {
  # Long names are cut in the file's name, so it is not looked for by that.
  for my $file (grep { ((stat $_)[9] // 0) >= $began } glob "\Q$folder\E/*.ips") {
    next if $seen{$file};
    open my $in, "<", $file or next;
    my (undef, @rest) = <$in>;
    # Not whole yet, perhaps.
    my $r = eval { JSON::PP->new->utf8->decode(join "", @rest) } or next;
    $seen{$file} = 1;
    next unless basename($r->{procPath} // "") eq $name || ($r->{procName} // "") eq $name;
    my $own = ($r->{parentProc} // "") eq ($r->{procName} // "");
    my ($e, $t) = ($r->{exception} // {}, $r->{termination} // {});
    print "== macOS on ", ($own ? "a process that $name had started" : $name), ":\n";
    print "  ", plain(join " ", grep { defined } @$e{qw(type signal subtype)}, @$t{qw(namespace indicator)}), "\n";
    my $asi = $r->{asi} // {};
    print "  ", plain($_), "\n" for map { @{$asi->{$_}} } sort keys %$asi;
    my $thread = ($r->{threads} // [])->[$r->{faultingThread} // 0] // {};
    print "  in the thread ", plain($thread->{name}), "\n" if $thread->{name};
    for my $f (@{$thread->{frames} // []}[0 .. 39]) {
      last unless $f;
      my $image = ($r->{usedImages} // [])->[$f->{imageIndex} // 0] // {};
      print "    ", plain($image->{name} // "?"), "  ", without_folders($f->{symbol} // "?"), "\n";
    }
    exit 0 unless $own;
  }
  last if time >= $until;
  select undef, undef, undef, 0.5;
}
print "== macOS has written no report on $name itself.\n";
