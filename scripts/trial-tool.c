// What stands in a tool's place in the test copy of scripts/trial.sh. It shuts itself in, looks whether that has worked, and then becomes
// the real tool, which is in the trial's folder. macOS keeps the tool in, and every program it starts, for as long as they run:
//
//   - nothing in anybody's home folder or on another disk can be read or written, and nothing at all is written outside the trial's folder
//   - no connection to anywhere, not to GitHub, and not to a socket such as Allele's
//   - no program from outside the trial's folder can be started, such as gh, git or open
//   - the installed Millryte cannot be asked for anything
//
// The home folder is the one in macOS's list of users, and not the one in HOME: some tools ask that list as well.
// If any of it does not hold, the tool does not start.
//
//   cc -DTOOL='"floor"' -DSAYS='"floor 0.8.0"' -DDIR='"/Users/Shared/..."' -o floor trial-tool.c
//
// `--version` is answered here, because the bundle is made before the trial's folder is there. `--kept-in` only looks.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <pwd.h>
#include <sandbox.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

static int no(const char *what) {
  fprintf(stderr, "%s: this is a trial, and %s. It was not started.\n", TOOL, what);
  return 78;
}

// What a tool may be told. Everything else stays outside: names of stores, keys for GitHub, places of settings.
static int may_know(const char *v) {
  static const char *all[] = {"MILLRYTE_",    "LANG=",           "PATH=",      "USER=", "CLAUDE_CODE_SESSION_ID=",
                              "FLOOR_AGENT=", "RULEBOOK_AGENT=", "STAND_IN="};
  for (size_t i = 0; i < sizeof all / sizeof *all; i++)
    if (!strncmp(v, all[i], strlen(all[i]))) return 1;
  return 0;
}

// Each has to be refused by macOS, and not only fail.
static int home_is_shut(const char *home) {
  int f = open(home, O_RDONLY | O_DIRECTORY);
  if (f >= 0) close(f);
  return f < 0 && errno == EPERM;
}
static int network_is_shut(void) {
  // Nobody is asked: this Mac's own port 9.
  struct sockaddr_in to = {.sin_len = sizeof to, .sin_family = AF_INET, .sin_port = htons(9)};
  to.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
  int s = socket(AF_INET, SOCK_STREAM, 0);
  int shut = s >= 0 && connect(s, (struct sockaddr *)&to, sizeof to) < 0 && errno == EPERM;
  if (s >= 0) close(s);
  return shut;
}
static int programs_are_shut(void) {
  pid_t pid;
  char *args[] = {"true", NULL};
  int e = posix_spawn(&pid, "/usr/bin/true", NULL, NULL, args, environ);
  if (e == 0) waitpid(pid, NULL, 0);
  return e == EPERM;
}

int main(int n, char **args) {
  if (n == 2 && !strcmp(args[1], "--version")) return puts(SAYS) < 0;
  struct passwd *me = getpwuid(getuid());
  // The text below is a list of rules, and a quotation mark would end a name in it.
  if (!me || !me->pw_dir || me->pw_dir[0] != '/' || strpbrk(me->pw_dir, "\"\\")) return no("the home folder is not known");
  static char home[1024], up[4096], rules[16384];
  if (!realpath(me->pw_dir, home)) return no("the home folder cannot be found");
  // A path can be followed only if each folder on the way to it may be looked at.
  for (const char *p = strchr(&DIR[1], '/'); p; p = strchr(p + 1, '/')) {
    size_t at = strlen(up);
    snprintf(up + at, sizeof up - at, " (literal \"%.*s\")", (int)(p - DIR), DIR);
  }
  // The last rule that fits counts.
  int size = snprintf(rules, sizeof rules,
                      "(version 1)(allow default)"
                      "(deny file-write*)(allow file-write* (literal \"/dev/null\"))"
                      "(deny file-read* file-write* (subpath \"%s\") (subpath \"/Users\") (subpath \"/Volumes\"))"
                      "(allow file-read-metadata%s)"
                      "(allow file-read* file-write* (subpath \"%s\"))"
                      "(deny network-outbound)"
                      "(deny process-exec*)(allow process-exec* (subpath \"%s\"))"
                      "(deny mach-lookup (global-name \"au.com.deverge.millryte.links\"))",
                      home, up, DIR, DIR);
  if (size < 0 || size >= (int)sizeof rules) return no("its folder has too long a name");

  static char *env[256];
  int k = 0;
  for (char **v = environ; *v && k < 250; v++)
    if (may_know(*v)) env[k++] = *v;
  env[k++] = "HOME=" DIR;
  env[k++] = "TMPDIR=" DIR "/tmp";
  environ = env;
  if (chdir(DIR)) return no("its folder is not there");

  char *why = NULL;
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
  if (sandbox_init(rules, 0, &why)) return no(why ? why : "macOS did not shut it in");
  if (!home_is_shut(home)) return no("it could still read the home folder");
  if (!network_is_shut()) return no("it could still connect to something");
  if (!programs_are_shut()) return no("it could still start other programs");
  if (n == 2 && !strcmp(args[1], "--kept-in")) return puts(TOOL " is kept in " DIR) < 0;
  execv(DIR "/tools/" TOOL, args);
  return no(strerror(errno));
}
