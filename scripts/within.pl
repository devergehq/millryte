#!/usr/bin/perl
# Runs a command, and ends it with everything that it started if it takes too long: scripts/within.pl <seconds> <command...>
# Its exit code is that of the command, or 124 if the time was up. macOS has no `timeout`.
use strict; use warnings; use POSIX "WNOHANG";
my $limit = shift; die "within.pl <seconds> <command...>\n" unless @ARGV && $limit =~ /^[1-9]\d*$/;
my $pid = fork // die "fork: $!\n";
if (!$pid) { setpgrp; exec { $ARGV[0] } @ARGV or do { warn "$ARGV[0]: $!\n"; exit 127 } }
my $why = "";
my $end = sub { $why = shift; kill "KILL", -$pid; kill "KILL", $pid };
$SIG{ALRM} = sub { $end->("time") };
# It has a group of its own, so Ctrl-C does not reach it by itself.
$SIG{$_} = $end for qw(INT TERM HUP);
alarm $limit;
# In short steps: Perl answers a signal that comes just before a long wait only when that wait is over.
select undef, undef, undef, 0.02 until waitpid($pid, WNOHANG);
my $code = $?;
if ($why eq "time") { warn "no answer from $ARGV[0] after $limit seconds\n"; exit 124 }
exit($code & 127 ? 128 + ($code & 127) : $code >> 8);
