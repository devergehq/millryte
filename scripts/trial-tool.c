// The wall around each tool in the test copy of scripts/trial.sh. It is linked into the tool itself and runs before the tool's first line,
// however the tool is started. So there is no file of the tool without it. It shuts the tool in, looks whether that has worked, and
// otherwise ends it. macOS then keeps the tool in, and every program it starts, for as long as they run:
//
//   - nothing in anybody's home folder or on another disk can be read or written, and nothing at all is written outside the trial's folder
//   - no connection to anywhere, not to GitHub, and not to a socket such as Allele's
//   - no program from outside the trial's folder can be started, such as gh, git or open, and macOS is not asked to open anything either
//   - no other program is sent a signal or an Apple event, and the installed Millryte cannot be asked for anything
//
// Not shut: what macOS's other services do for a program that asks them, such as the pasteboard. The tools of the trial ask none of them.
//
// The home folder is the one in macOS's list of users, and not the one in HOME: some tools ask that list as well.
// Each of these rules is tried, and if one does not hold, the tool does not start.
//
//   cc -c -DDIR='"/Users/Shared/..."' -o wall.o trial-tool.c, and then `cargo rustc ... -- -C link-arg=wall.o`
//
// Nothing of the tool may run before the wall is up. So the wall has to be the only thing that starts before main(), and all libraries have
// to be macOS's own. Otherwise the tool does not start, and `trial.sh build` fails.
//
// `--version` alone goes past it, because the bundle is made before the trial's folder is there. `--kept-in` only looks.
// A tool that one of these tools starts is refused: from inside, the home folder cannot be looked up.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#include <mach-o/ldsyms.h>
#include <pwd.h>
#include <sandbox.h>
#include <servers/bootstrap.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
// In macOS, but in none of its headers. 1: refused.
int sandbox_check(pid_t, const char *what, int filter, ...);

static void no(const char *what) {
  fprintf(stderr, "%s: this is a trial, and %s. It was not started.\n", getprogname(), what);
  _exit(78);
}

// What a tool may be told. Everything else stays outside: names of stores, keys for GitHub, places of settings.
static int may_know(const char *v) {
  static const char *all[] = {"MILLRYTE_",    "LANG=",           "PATH=",      "USER=", "CLAUDE_CODE_SESSION_ID=",
                              "FLOOR_AGENT=", "RULEBOOK_AGENT=", "STAND_IN="};
  for (size_t i = 0; i < sizeof all / sizeof *all; i++)
    if (!strncmp(v, all[i], strlen(all[i]))) return 1;
  return 0;
}

static int is_first(void) {
  static const char *where[] = {"__DATA_CONST", "__DATA", "__TEXT"};
  unsigned long size, all = 0;
  // The linker writes the list in one of two ways: addresses, or offsets of four bytes.
  for (int i = 0; i < 3; i++) {
    if (getsectiondata(&_mh_execute_header, where[i], "__mod_init_func", &size)) all += size / sizeof(void *);
    if (getsectiondata(&_mh_execute_header, where[i], "__init_offsets", &size)) all += size / 4;
  }
  for (uint32_t i = 0; i < _dyld_image_count(); i++) {
    const char *at = _dyld_get_image_name(i);
    int own = (const void *)_dyld_get_image_header(i) == (const void *)&_mh_execute_header;
    if (!own && strncmp(at, "/usr/lib/", 9) && strncmp(at, "/System/", 8)) return 0;
  }
  return all == 1;
}

// Each has to be refused by macOS, and not only fail.
static int folder_is_shut(const char *at) {
  int f = open(at, O_RDONLY | O_DIRECTORY);
  if (f >= 0) close(f);
  return f < 0 && errno == EPERM;
}
static int writing_is_shut(const char *temp) {
  char at[1200];
  snprintf(at, sizeof at, "%s/millryte-trial-%d", temp, getpid());
  int f = open(at, O_CREAT | O_EXCL | O_WRONLY, 0600);
  if (f < 0) return errno == EPERM;
  close(f);
  unlink(at);
  return 0;
}
static int links_are_shut(void) {
  mach_port_t port = MACH_PORT_NULL;
  // "Unknown" would only mean that the installed Millryte does not run.
  return bootstrap_look_up(bootstrap_port, "au.com.deverge.millryte.links", &port) == BOOTSTRAP_NOT_PRIVILEGED;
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

__attribute__((constructor)) static void wall(int n, char **args) {
  if (n == 2 && !strcmp(args[1], "--version")) return;
  if (!is_first()) no("something else of it runs before it is shut in");
  struct passwd *me = getpwuid(getuid());
  // The text below is a list of rules, and a quotation mark would end a name in it.
  if (!me || !me->pw_dir || me->pw_dir[0] != '/' || strpbrk(me->pw_dir, "\"\\")) no("the home folder is not known");
  static char home[1024], temp[1024], up[4096], rules[16384];
  if (!realpath(me->pw_dir, home)) no("the home folder cannot be found");
  if (!confstr(_CS_DARWIN_USER_TEMP_DIR, temp, sizeof temp)) no("the folder for temporary files is not known");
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
                      "(deny lsopen)(deny appleevent-send)(deny signal)(allow signal (target self))"
                      "(deny mach-lookup (global-name \"au.com.deverge.millryte.links\"))",
                      home, up, DIR, DIR);
  if (size < 0 || size >= (int)sizeof rules) no("its folder has too long a name");

  static char *env[256];
  int k = 0;
  for (char **v = environ; *v && k < 250; v++)
    if (may_know(*v)) env[k++] = *v;
  env[k++] = "HOME=" DIR;
  env[k++] = "TMPDIR=" DIR "/tmp";
  environ = env;
  if (chdir(DIR)) no("its folder is not there");

  char *why = NULL;
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
  if (sandbox_init(rules, 0, &why)) no(why ? why : "macOS did not shut it in");
  if (!folder_is_shut(home)) no("it could still read the home folder");
  if (!folder_is_shut("/Users")) no("it could still read other home folders");
  if (!folder_is_shut("/Volumes")) no("it could still read other disks");
  if (!writing_is_shut(temp)) no("it could still write outside its folder");
  if (!network_is_shut()) no("it could still connect to something");
  if (!programs_are_shut()) no("it could still start other programs");
  if (sandbox_check(getpid(), "lsopen", 0) != 1) no("it could still have macOS open something");
  if (sandbox_check(getpid(), "appleevent-send", 0) != 1) no("it could still send Apple events");
  if (kill(getppid(), 0) == 0) no("it could still send signals");
  if (!links_are_shut()) no("it could still ask the installed Millryte");
  if (n == 2 && !strcmp(args[1], "--kept-in")) {
    printf("%s is kept in %s\n", getprogname(), DIR);
    fflush(stdout);
    _exit(0);
  }
}
