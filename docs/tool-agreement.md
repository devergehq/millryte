# The agreement between the app and its tools

How Millryte runs Drafting Desk, Review Desk, the Floor and the rulebook. This is version **1**.

- It says **how**. The design says why; `D-` and `R-` numbers point there.
- *Must* means a test fails without it. "The app" includes its update helper unless a line says otherwise.
- This holds the rules for every tool and for the app. The app does not do all of it yet:
  [what is not built](app.md#not-built-yet).
- What two Macs say to each other when one uses the tools of the other is in [mac-agreement.md](mac-agreement.md).
- The three risky parts have working proofs in [`proofs/`](../proofs/README.md).

| Part | The answer in one line |
|---|---|
| [1. Ports and names](#1-ports-and-names) | The app opens both listeners and passes them on. The tool answers at `http://<tool>.localhost:<port>` |
| [2. Stopping](#2-stopping) | Standard input ends, the tool ends |
| [3. Health](#3-health) | `GET /health`, from the store and not from constants |
| [4. The lock and the journal](#4-the-lock-and-the-journal) | `~/.millryte/lock` and `~/.millryte/journal.json`. Tools never write the journal |
| [5. Safe mode](#5-safe-mode) | `MILLRYTE_SAFE_MODE=1`: contact nothing, and refuse the real store |
| [6. Store versions](#6-store-versions) | `PRAGMA user_version`, read before anything is written |
| [7. The sign-in link](#7-the-sign-in-link) | The desk says hello, macOS checks the app's answer, and only the reply to it holds the link |
| [8. No app](#8-no-app) | As before this agreement, plus the sign-in and refusal rules |

## The start line

The app runs `<tool> serve --from-app` with no other option, and writes one line of JSON to its standard input:

```json
{"agreement":1,"ports":[3,4],"address":"http://floor.localhost:4777","hostname":null,"changes":true,"end_sign_ins":false}
```

| Field | Meaning |
|---|---|
| `agreement` | This document's version. A tool that does not know it exits with 64 |
| `ports` | File numbers of two open listeners: `127.0.0.1` first, then `::1`, on the same port |
| `address` | The tool's own address. Always plain `http`, with the port. [Which ones a tool refuses](#which-address-a-tool-accepts) |
| `hostname` | One more name that the user gave this tool, such as `floor.example.test`, or `null`. The app does not check where it leads |
| `changes` | `false`: refuse every change made on the page, and start nothing that writes by itself |
| `end_sign_ins` | `true`: forget every sign-in kept from an earlier run (D-44). Nothing to do while sign-ins live in memory |
| `mac` | Only on a Mac that others have joined: `{"id":"…","name":"…"}`, this Mac itself. See [the agreement between two Macs](mac-agreement.md#2-who-made-it) |

Later lines are sent while the tool runs. A tool ignores fields it does not know, and a line that is not JSON.

| Line | What the tool does |
|---|---|
| `{"changes":false}` or `{"changes":true}` | Refuses or accepts changes from now on. Refused: `503`, `Retry-After: 5`, "updating, try again in a moment" |
| `{"open":"<ticket>"}` | Sends a sign-in link to the app ([part 7](#7-the-sign-in-link)) |

**While `changes` is `false`, 503 comes before the sign-in check**, and after the checks of `Host` and `Origin`. So the
app can see in a trial, where nobody signs in, that changes are refused.

A changed port, address or name means a restart, not a line.

**What `serve --from-app` exits with:** `0` when standard input ended, also before a start line, or on SIGTERM. `64` when
the start line or a listener is wrong, `78` when the store is refused (parts 5 and 6). The app does not retry 64 or 78,
and shows the last line of standard error. Anything else is a crash, and so is 0 when the app did not close the pipe.

**The environment.** The app sets `PATH` to the user's own (D-44), and removes `MILLRYTE_LOCK_FD`, `MILLRYTE_SAFE_MODE`
and the four store variables before it adds the ones it means. It also removes `XPC_SERVICE_NAME`, macOS's name for the
app's own job.

## 1. Ports and names

**The app** binds `127.0.0.1:<port>` and `[::1]:<port>`, both or neither, and keeps them for as long as it runs. It
passes copies to the tool. While the tool is stopped it answers on them itself, with `503` and "not running".

After a crash, macOS starts the app again while its old tools are still finishing, and they still hold the ports. So the
app tries to bind for **15 seconds** before it says that a port is taken and by what (D-44). It then tries again every 10
seconds. None of this counts as a failure of the tool.

**The tool**, before it starts any thread or program:

1. Calls `listen` on each number. macOS cannot be asked whether a socket is listening, and this fails on one that cannot.
2. Checks that each has a loopback address, that both have the port in `address`, and that it
   [accepts that address](#which-address-a-tool-accepts).
3. Sets close-on-exec on each. Otherwise `gh` or `git` keeps the port after the tool has gone.
4. Sets the blocking mode it needs, **on the listener and on every accepted connection**. The app and the tool share the
   socket and so its mode, and on macOS an accepted connection copies it.

It opens no listener of its own, and serves both the same way.

**Names.** `<tool>` is `drafting-desk`, `review-desk`, `floor` or `rulebook`. Compare the whole `Host`. Browsers send
it in lower case, so ignoring case is allowed and not required.

| `Host` | `GET` | Anything else |
|---|---|---|
| The one in `address` | Answered | Answered if `Origin` is `address` |
| `hostname`, when given | Answered | Answered if `Origin` is `https://<hostname>` |
| `127.0.0.1`, `localhost` or `[::1]`, with the port | `307` to `address` with the same path and query, and `Cache-Control: no-store` | `403` |
| Any other | Refused | Refused |

`307` and not `301`: a browser remembers a `301`, and would still follow it when the tool runs without the app.

**Every change needs the sign-in** (D-63, R-27), at every address, with or without the app. A change is any request that
is not `GET`, except trading a sign-in link, unlocking the rulebook, and `POST /use`. `HEAD` changes nothing: a tool may
answer it as the table says for `GET`, or refuse it.

**Time limits on links, unlocks and sign-ins count time asleep.** Rust's `Instant` stops while the Mac sleeps, so it is not
enough alone. Use `clock_gettime` with `CLOCK_MONOTONIC` or `CLOCK_MONOTONIC_RAW`, or `Instant` and the date together,
where the first to run out ends it. The 60 seconds of [part 4](#4-the-lock-and-the-journal) may use any clock.

*Example.* `curl -i http://127.0.0.1:4777/wall` gives `307` and `Location: http://floor.localhost:4777/wall`.

*Test.* Play the app as [`proofs/src/bin/ports.rs`](../proofs/src/bin/ports.rs) does. Ask both addresses for each row of
the table. Kill the tool with SIGKILL and check that the port was never free. Start it with a long-running child and check
that the child holds neither listener.

### Which address a tool accepts

`address` is `http://<name>.localhost:<port>` and nothing after it. The tool exits with 64 for any other.

| `<name>` | Without safe mode | In safe mode |
|---|---|---|
| The tool's own | Accepted | Accepted only when `changes` is `false`: a trial. Otherwise 64 |
| The name of another of the four tools | 64 | **64** |
| Any other single label, such as `dd-1642`: 1 to 63 of `a-z`, `0-9` and `-`, with no `-` at either end | 64 | Accepted |
| Anything else | 64 | 64 |

**The port must always be the listeners' port**, in safe mode too.

Browsers do not keep cookies apart by port. So a copy that people sign in to, at the same name as a real tool, would
overwrite the real tool's sign-in. Two more rules in safe mode close the other ways to a real tool's name:

- **`hostname` must be `null`**, or the tool exits with 64.
- **`serve --hostname`, run by hand, takes only `<name>.localhost`** with a name from the third row. A tool cannot know which
  other names the real tools have. It refuses anything else with its usual error.

**A development copy** therefore has a name of its own (D-23), given by whoever starts it. **A trial during an update** keeps
the tool's own name, on spare ports, and ignores a later `{"changes":true}`. The app opens
no page of a trial and never shows its port. No link leaves it either: in safe mode a tool sends none to the app
([part 5](#5-safe-mode)), and with `--from-app` it never prints one ([part 7](#7-the-sign-in-link)).

*Example.* With safe mode on, `http://dd-1642.localhost:51234` starts Drafting Desk, and `http://floor.localhost:51234`
makes it exit with 64.

*Test.* Give the tool two working listeners and try each cell of the table, its own name with another port, and a
`hostname` in safe mode. Without working listeners every case exits with 64, and the test shows nothing. The proof `ports`
shows how. Then run `serve` by hand in safe mode with `--hostname` set to a copy's name, a real tool's, and one that does not
end in `.localhost`.

## 2. Stopping

The app holds the only write end of the pipe to the tool's standard input. **To the tool, SIGTERM means the same as the end
of standard input.** It then takes no new requests, finishes the one it is answering for up to 3 seconds, closes its
store and exits with 0. A second signal changes nothing.

| | The app stops the tool | The app dies |
|---|---|---|
| First | The app closes the pipe | The pipe closes, and macOS sends SIGTERM to the app's process group, both at once |
| Then | The tool finishes and exits | The same. macOS may already have started the new app, which waits for the port ([part 1](#1-ports-and-names)) |
| If it does not | After 5 seconds the app sends SIGTERM, and 2 seconds later SIGKILL, to that process id only | It keeps its port, and the menu names it. The new app did not start it, so it does not stop it |

- **Only with `--from-app`.** Run by hand, a tool must not end because its standard input did.
- **The tool stays in the app's process group.** It must not call `setsid` or `setpgid`, or macOS misses it.
- **No other program may get a write end.** If one leaks into the next tool, neither notices the app dying. Close-on-exec
  alone is not enough: macOS makes a pipe and marks it in two steps, and a program started in between gets it. So the app
  makes the pipe and starts the program under one lock that covers **every** program it starts, or starts them all with
  `POSIX_SPAWN_CLOEXEC_DEFAULT`.

*Example.* `kill -9` the app: macOS starts it again at once, while the old tools finish. They are gone within 5 seconds, the
new app gets the ports, and it starts the tools.

*Test.* During a slow request close the pipe, then in another run send SIGTERM: each time the answer arrives whole and the
exit code is 0. The proofs kill an app with two tools (`ports`), and an app whose child does not watch the pipe (`link`).

## 3. Health

`GET /health` on all four, at the root, with no sign-in. It follows the name table above, so the app connects to each
loopback address and sends the tool's own `Host`.

```json
{
  "agreement": 1,
  "tool": "floor",
  "version": "0.4.0",
  "status": "ok",
  "pid": 4242,
  "store": { "path": "/path/to/floor.db", "version": 4, "counts": { "agents": 31, "topics": 12, "entries": 95 } },
  "safe_mode": false,
  "changes": true,
  "last_use": "2026-12-22T09:35:21Z",
  "unsent": false
}
```

| Field | Rule |
|---|---|
| `status` | `ok` with `200`. `failing` with `503` and an `error` sentence when the store cannot be read |
| `store` | Whole while `status` is `ok`. Otherwise parts of it, or all of it, may be missing |
| `store.version` | Read from the open store, for each answer. Never the number the program was built with |
| `store.counts` | Rows, by name. Each tool documents which. A name, once reported, is never dropped and never gets another meaning. New ones may be added |
| `last_use` | When a person last typed or clicked on a page. `null` if not since this start |
| `unsent` | Whether a page last reported text that has not been sent |
| `passphrase_set_at` | The rulebook only: when the passphrase was set, or `null`. Missing while `status` is `failing` |

It holds no link, token, or anything a person or agent wrote.

**`POST /use`** is how a page reports use: `{"unsent": true}`, on typing or clicking, at most once a minute, and once when
the text is sent or cleared. An open tab that refreshes itself is not use. It needs the right `Host`, `Origin` and JSON,
but no sign-in, because it changes no record. The answer is `204`. The app keeps the last value it saw across a restart.

**The app's side.** It asks both addresses every 10 seconds and waits up to 5. Three misses in a row count as a crash. A
tool is healthy when `status` is `ok`, and `agreement`, `tool`, `version` and `safe_mode` are what the app expects.

**In a trial** the app runs the *current* version on the copy first, then the new one on the same copy. It compares nothing
with the real store, which agents keep writing to.

- **Every count the current version reports must be there and match** (D-32). One that the new version leaves out makes it a
  bad version, because the rows could be gone. So a tool that reorganises its data goes on reporting what the old name
  counted.
- **A wrong answer counts once it has lasted 10 seconds**, because a tool may say `failing` while it opens its store. They
  begin at the first wrong answer, not at the start of the program: a slow first start has 2 minutes of its own.

*Test.* Change `user_version` in a copy under a running tool, and see the answer change. Make the store unreadable, and
get `503`.

## 4. The lock and the journal

| | `~/.millryte/lock` | `~/.millryte/journal.json` |
|---|---|---|
| Holds | Nothing. It is only ever locked | Where an update has got to |
| Written by | Nobody | Whoever `owner` names: the app, then the helper. **Never a tool or a command** |
| Read by | - | App, helper, launcher, MCP process, waiting commands |
| Made by | Whoever first needs it, mode `0600` | The app. No file means no update |
| Never | Deleted, renamed or replaced: a new file is a second lock | Written in place: write a new file, `F_FULLFSYNC`, rename, sync the folder |

The lock is `flock`, always tried without blocking, every 100 ms. macOS frees it when the last process holding that open
file ends, however it ends. `MILLRYTE_HOME` moves the folder, and is obeyed in safe mode only.

### The journal

```json
{"format":1,"state":"holding","owner":"app","update":"8d853003a0395ca2","swaps":12,"from":"1.2.0","to":"1.3.0","stores":[{"tool":"floor","from":4,"to":5}]}
```

- **`swaps` goes up by one each time the app in place changes, in either direction.** An update that is put back raises it
  twice. It is raised in the first write *after* the swap. A helper that finds `ready` or `going_back` after a restart
  cannot know whether a swap was counted, so it raises it as well. One too many only makes a command start again.
- `owner` is `app` or `helper`: the only one that may write the journal, and the one that clears it.
- `stores` lists only the stores whose version changes, or may change. Of one that may, `from` and `to` are the same.
- `update` is a new random name for each update. Its plan, its backup and the user's answers carry it, so that nothing of an
  earlier update is taken for this one. Tools and commands do not need it.
- **Clearing** means writing `none`, with `owner` back to `app` and `swaps` kept. The file is never deleted.

| `state` | In the design's table | Commands, if `stores` is empty | Commands, if it is not |
|---|---|---|---|
| no file, `none`, `trying` | Nothing, or trying on a copy | Run | Run |
| `holding`, `backing_up`, `ready` | Holding, backing up, ready to swap | Run | **Wait** |
| `swapped`, `going_back` | Swapped not checked, going back | Run | **Wait** |
| `done` | Done | Run | Run |
| Anything else, another `format`, or not JSON | - | **Wait** | **Wait** |

### Who clears it after a restart

| `state` | `owner` | Who acts | What |
|---|---|---|---|
| `trying`, `holding` | `app` | The app | Nothing real has changed. It clears the journal, removes any helper, deletes the trial copies, and then starts the tools |
| `holding` to `going_back` | `helper` | The helper, which macOS starts again | What the design's table says (S-2). The app stays down ([next part](#keeping-the-app-down)) |
| `done` | `helper` | The helper | Clears the journal and removes itself |

**If the helper is gone,** because the user switched it off or its files were deleted, the app gives macOS its job again and
leaves the journal to it. The app never clears a journal the helper owns, and never finishes an update in its place. It looks
at every start and every 10 seconds while `owner` is `helper`. A job that has had no process for 10 seconds counts as
gone: macOS also keeps a job whose program was deleted.

- The program is the copy in `~/.millryte/update/helper` if its signature is good, or else the helper in the app's own
  bundle, copied there first. The job is always `<app identifier>.helper`, and macOS has only one job of a name, so
  there are never two.
- **A helper goes on in the format that it finds,** for the journal and for `waiting.json`. The one in the bundle can be newer than the
  app that is put back, and that app has to read both.
- If macOS refuses the job, or never runs it, the app starts no tool and says that Millryte has to be turned on under Login
  Items. It keeps trying. In `done` it says nothing, because the update is decided and the tools run.
- Once the journal is its own again, the app removes a job that was left behind, with its file.

**If the app cannot clear its own journal**, on a full disk for example, it keeps trying, and commands wait until then. It
starts the tools meanwhile only if macOS says that the helper's job does not exist. Without that answer it starts none and
says why, because a helper may be taking the journal over at that moment. Copies that cannot be deleted stop nothing.

**At every start** the app deletes trial copies, also when the journal is clear: it can have ended between the two.

**A journal that cannot be read** (not JSON, another `format`, or a value that is not in this document) may be the helper's.
A power cut cannot cause one, because each write is whole. The app leaves it as it is, holds no port, starts no tool, and
says why in the menu and in `millryte status`. If macOS has the helper's job, it says that an update is being finished.
Otherwise it says what the user can do: install the newest Millryte, and if that does not help, move the file to the Bin.
Once the file is gone or can be read again, the app ends with 1, and macOS starts it afresh.

**Why the app cleans up first:** while `owner` is `app`, nothing real has changed and there may be no helper yet. If the app
stopped in `holding`, nothing else would clear the journal, and commands would wait for ever. If it stopped in `trying`,
nothing else would delete the trial copies. S-2 has had the same steps since revision 6,
with the copies before the journal. Here the journal goes first, because commands wait for it.

### Keeping the app down

macOS restarts the app when it ends, so "the app quits" is not enough by itself. Its launch agent therefore has `KeepAlive`
with `SuccessfulExit` set to false: **after exit code 0 it stays down**, and after a crash or SIGKILL it comes back. Its
`ExitTimeOut` is 15 seconds: stopping a tool can take 7 ([part 2](#2-stopping)), and macOS gives 5.

- The app exits with 0 when it hands over, when the user quits it, and on SIGTERM.
- **Before it quits or ends on SIGTERM, it clears a journal that is still its own**, stops the tools, and then deletes the
  trial copies. Nobody else would clear it, because the app stays down, and commands would wait until somebody opens it.
  One case is left: on a completely full disk it cannot clear the journal. It tries for 2 seconds and ends, and commands
  wait until the app is opened again.
- **Every start begins with the journal**, before ports, tools or the menu. While `owner` is `helper`:

| `state` | The app |
|---|---|
| `swapped`, its own version is `to`, and macOS has the helper's job | Runs, and starts the tools with `changes` false |
| `done` | Runs as usual |
| Anything else | Runs with no tools, holds no ports and changes nothing. The menu says what is being waited for |

- Once nothing is in the way any more, such an app ends with 1, and macOS starts it afresh.

- Just before it swaps, in either direction, the helper asks macOS that the app's job has no process, and stops one if it
  has. An app that starts in between starts no tool.
- The helper starts the app through the service manager after each swap, and whenever it ends an update without one.
- **The helper ends only when an app runs, or it stays and somebody can see why.** Normally the app's menu says it. If no app
  can, the helper shows one message by itself, once for each update.

### Who holds the lock

| Who | How | When |
|---|---|---|
| A command, through the launcher | Shared | While it runs |
| A waiting command (`inbox --wait`, `report --in`) | Shared | Only while it looks |
| An MCP server, started for one request | Shared | From its start until it has ended |
| A command that the app runs for [another Mac](mac-agreement.md) | Shared | From its start until it has ended, and a waiting one as above |
| A tool the app started, as a server for its page | Not at all | The app stops all four before it asks for the lock |
| The app, then the helper | Alone | From `holding` to Done, only when a store changes version |

**When a store changes version**, the app:

1. Writes `holding` *before* it asks for the lock, or new commands would keep it out. Then it stops the four tools.
2. For up to 30 seconds in all, tries for the lock, and once it has it, [looks for programs](#who-has-a-store-open) that
   have a store open, again and again, 200 ms apart. **One look is not enough:** a program
   that holds no lock may be just closing its store.
3. If a program still has one open, or the last look got no answer, clears the journal, lets go, starts the tools and names
   the program, or its session, in the menu. That is how it finds a program older than the app, which knows nothing of the lock.

**Handing over.** macOS starts the helper, so it is not the app's child and inherits nothing.

1. The app registers the helper before it holds anything, and waits up to 60 seconds for it to connect to a Unix socket. It
   makes sure that the one who connects is the process that macOS names for this job.
2. The app writes `holding`, and takes the lock if a store changes. It sends the helper the open lock file (`SCM_RIGHTS`).
   When no store changes there is no lock to send, and the rest is the same.
3. The helper checks the lock and the update's plan, and answers "ready" within 10 seconds. It writes nothing yet.
4. **The app writes `"owner":"helper"` itself**, as its last write, stops its tools and exits with 0. So there is never
   a moment with two who may write. The helper does nothing until it reads that, and until macOS says the app's job has
   no process.
5. If anything fails before step 4, the app clears its journal, starts the tools, and removes the helper's job.

If the helper dies the lock is free until macOS starts it again and it takes it back. The journal keeps commands out
meanwhile, which is why both are needed.

**Before a store is put back**, the helper must hold the lock, and look again and again until no program has that store
open. It has no time limit: data written by an open program would be lost (R-22). The old app is already back by then. It
starts no tools until Done. It looks too, only to name the program in its menu.

### How an update ends

| Ends as | App in place | Changed stores |
|---|---|---|
| Worked | The new one | As the new version made them |
| Went back | The old one | The backup from before the update |
| Kept, because the user chose it when going back did not succeed | The new one | As the new version made them |
| Another app was put in place by hand | That one | Older than `to`: the backup. Otherwise as they are |

- **Every ending goes through `done`.** The helper writes the result and `done`, starts the app, writes `none` with
  `owner` back to `app`, and removes itself. After `done` nothing is undone.
- **The rule for the data:** an app older than `to` gets the data from before the update, and `to` itself keeps the data
  that it has. An older version never has to read what a newer one wrote.
- **What the new version wrote is kept.** Before a backup is put back, the store as it is goes beside that backup, as
  `<tool>.before-going-back-<n>.db`.
- The backup of an update that was kept without passing its check is not deleted until a later update has worked.
- **Both apps, and the helper's copy, must have Millryte's signature** (part 7), each with its own identifier: the app's, and
  `<identifier>.helper`. Each app has its own table of tools, so a changed table comes and goes with its app.
- **An app with its own `NSUpdateSecurityPolicy` is not installed.** It could keep the helper from taking it back.
- On battery power below 20% no update starts. The app looks before the trial and again before the hand-over.

**What the helper waits for** is in `~/.millryte/update/waiting.json`, which only the helper writes and the app shows.
The user's answer is a file beside it, with the update's name in its first line. The helper takes no other answer:

| File | The user |
|---|---|
| `keep` | Keeps the new version |
| `by-hand` | Puts an app into Applications in the Finder, which does not replace one that is open. The app quits for it, and the helper does not start it again until there is another one, or for 10 minutes. If the user opens it before that, it offers the same again |
| `give-up` | Goes on without a backup that cannot be used. That tool refuses its store until there is a new version, and the others run |
| `begin-empty` | Lets the tools named in the next lines begin with no data, because nothing is left of it |

The user agreed to these texts on 23 December 2026: "Quit Millryte to Replace It", below it "Download first. It stays closed
until you have replaced it, or for 10 minutes.", and "Go on without the backups of Floor and Rulebook?".

**If macOS does not let the helper replace the app,** the helper waits, says how to allow it, and tries again by itself.

### Who has a store open

The app and the helper never ask macOS about other programs themselves. A question about a program that is stuck in the
kernel gets the one who asks stuck too, and no signal ends that. So each look is a program of its own, **the asker**:

- It asks about one program at a time (`proc_pidinfo`, `proc_pidfdinfo`), and writes each process id before it asks.
  `proc_listpidspath` asks about all of them in one call, and cannot say which one it is stuck on.
- It compares device and inode with the store, its `-wal` and its `-shm`. **A file that is not there is not open:** the last
  two are normally gone after a clean close.
- Some errors only mean "go on to the next one":

| Asked about | Error | Why |
|---|---|---|
| A program | `ESRCH` | It has ended |
| A program | `EPERM` | It is another user's or the system's, and macOS does not show it |
| One open file | `EBADF`, `ENOENT`, `ENOTSUP`, `ESRCH` | It was closed meanwhile, or the program has ended |
| One open file | `EPERM` | The asker may not see this file. It is not the store, whose device and inode the asker has just read |

- Any other error is no answer, and so is nothing within 5 seconds. **No answer never means "nobody".**
- It does not get the lock file. Stuck, it would keep commands out until the Mac restarts.
- Whoever started it ends it with SIGKILL after the 5 seconds, or one that is only paused would block every later look. They
  do not wait for it, and start no second one before it has ended.

With no answer, the menu names the program that was being asked about, or says that macOS gave no answer if there was none
yet. When a store is being put back, it also says to restart the Mac if this lasts: that ends the stuck program, and the
journal then lets the helper carry on.

**Whose program it is** is asked only once the update is called off and everybody goes on, or while a store waits to be put
back. It changes nothing but the text. `millryte whose`, again a program of its own, has one second:

- It follows the programs that started this one up to the first with a record of a Claude Code session,
  `~/.claude/sessions/<pid>.json`. The record counts only if it names the second in which that program began. Nobody
  promises this format, so whatever does not fit means that no session is known. It reads nothing else in that folder.
- The menu and `millryte status` name the session and its project. A session that was renamed in Allele can still have its
  old name there, and the project helps to find it. Without a session they name the program and its number, as the log
  always does.
- "Restart" is said only if the path that the program was started from is the launcher now. Otherwise the same old program
  would come back. So whoever takes a command over has to put the link at exactly the old path.
- Millryte never ends a session.

**What it does not find:** a program of another user or of the system that has a store open, and one that was killed but
cannot finish ending. macOS answers `ESRCH` for that one too. It runs no more of its own code.

### The launcher

The commands on PATH are links to one small program, `~/.millryte/launcher`. It stands outside the app and becomes the
tool that is in the app now: `~/.millryte/app/Contents/Helpers/<name of the link>`, where `app` is a link to the app. It
takes the name from macOS and not from its first argument. Any other name than the four and `millryte` ends with 64. The app itself and the
update helper start tools from the bundle, never through the launcher.

**`millryte`** is the fifth link. `millryte mcp` is [an agent's connection to all four](#one-connection-for-all-four). With any other
word it becomes the app's own command, at once: it takes no lock and does not read the journal, because `millryte status` is what
one asks during an update. It closes a lock that it was handed. The other links do this:

1. **Before opening any file**, look at the number in `MILLRYTE_LOCK_FD`. If it is an open file with the lock file's device
   and inode (`fstat` against `stat` of the path), this command was **handed the lock** by one that holds it. The variable
   without the open file proves nothing. Opened first, the launcher's own file could land on a stale number and match.
2. Open the lock file and take it, shared. Do this also when it was handed on, so each command has its own to let go of.
   Then **close the one it was handed**, and never unlock it: that would take the lock from the caller. Left open, it would
   stay open in every program that the tool leaves behind, and hold up updates. If step 2 fails although the lock was
   handed on, the caller does not hold it either: go on as if nothing had been handed on.
3. Read the journal, **after** taking the lock. If commands wait and the lock was not handed on, let go, read the journal
   alone every 100 ms, and go back to 2 once it lets commands run. When the lock was handed on, the command runs. If it
   cannot read `swaps`, it passes on the caller's `MILLRYTE_SWAPS`. With neither, it waits like any other.
4. After 60 seconds, not counting time the Mac sleeps, exit with 75 and say why. The tool has not started. While it waits
   it says so only to a terminal, and Ctrl-C and SIGTERM end it at once.
5. Otherwise become the tool, with the lock file open and its number in `MILLRYTE_LOCK_FD`, and the `swaps` read in step 3
   in `MILLRYTE_SWAPS`. Arguments, folder and input are unchanged. The tool must not read its first `swaps` itself: a swap
   just before that would go unnoticed.

**When Macs are joined**, the launcher also says who is calling, or passes the call to the other Mac: see [the agreement between two Macs](mac-agreement.md).
Without a `mac.json` it does neither.

It exits with 69 and says what to do when there is no app, when the tool cannot be started, or when the lock file cannot be
opened. **It never runs an older copy instead.** An app or a tool that is not there is looked for again for one second,
because it may just be changing places. The `app` link is read again once the lock is held.

**With another `HOME`** it looks in that folder, finds no app and ends with 69. The tool alone would have run there. For a
scratch folder, start the tool by its full path.

Where the folder cannot be written, as in an agent's sandbox, the lock file is opened for reading. It locks just as well.
The app makes the file at its start, so that it is there.

**The app writes the launcher and the `app` link** at its start. It does this once it holds `~/.millryte/app.lock`, which
only one app of a folder can, and before it writes the journal. It does it only when they differ, but then also over a newer
launcher: after going back, the commands belong to the older app. An app that macOS runs from a temporary path writes neither.

**A launcher and an app one version apart must work together**, in both directions, so these are fixed: the names
`launcher`, `app`, `lock`, `journal.json` and `Contents/Helpers/<tool>`, the format of the journal, and the variables
`MILLRYTE_LOCK_FD` and `MILLRYTE_SWAPS`. A new format of the journal may only be written by an app whose launcher is in
place, and a launcher reads the format before its own too.

**`~/.millryte/commands.json`** says which commands were taken over: `{"links":{"floor":"/full/path/of/the/link"}}`. For each
one, the app looks every minute whether the first program of that name on the user's PATH is still the launcher. A later
`cargo install` replaces the link without a word. The menu and `millryte status` then name the command and the file.
Without this file, or while the
login shell has not said what the PATH is, the app says nothing about commands.

### The MCP process

An agent's session starts `floor mcp` or `rulebook mcp` once and keeps it for days. The launcher does not become the tool
then. It stays, as the session's **MCP process** (D-36), and starts **a fresh server for each request**: the tool itself,
with the same arguments, environment and folder, so the Floor still knows who is speaking. Between requests there is no
server, no lock is held and no store is open. A file handed on in `MILLRYTE_LOCK_FD` is closed at the start.

For each request, `initialize` and `tools/list` included, one after the other and in the session's order:

1. Open the lock file, take it shared and read the journal under it, as in steps 2 and 3 of the launcher.
2. Start the server with that open file, and close its own copy. **Never unlock it:** the server alone has the lock then,
   and an update gets it when the server has ended, not when it has answered.
3. Send the session's own `initialize`, keep the answer to itself, then send `notifications/initialized`. Left out when
   the request is `initialize`.
4. Pass the request on, and its answer back. Then close the server's input and wait until it has ended. If it does not end,
   SIGTERM after 5 seconds and SIGKILL 2 seconds later. The next server starts only after that.

**A request is passed on once and never sent again.** Until step 4 nothing was done, and every error says so:

| When | What the agent is told |
|---|---|
| Commands still wait 45 seconds after the call **arrived** | "Millryte is being updated. Nothing was done. Try again in a minute." |
| The call stood behind another for 45 seconds | "The Floor is still busy with an earlier call. Nothing was done. Try again in a minute." |
| The server gives no answer to `initialize` in 10 seconds | "Nothing was done. Try again." |
| The server ends before step 4 | The same, and "If it happens again, run `floor brief`: it says why." The store may not open |
| The server ends after that | "The Floor ended during this call. It may have been done. Look for it with floor_search before you repeat it." |
| There is no app, or the tool cannot be started | What the launcher says. It looks again at each call |
| The journal cannot be read | As the launcher says, and "ask the user to reconnect with /mcp": this process can be many versions older than the app |

These are results with `isError`, and the process stays up. It never exits with 75. It is 45 seconds and not the launcher's
60 because Codex gives up on a call [after 60](https://developers.openai.com/codex/config-reference), and what is done
after that is done twice.

- **A cancelled call** that was not passed on never runs. One that was passed on may finish, for up to 45 seconds more, and
  its answer is dropped.
- **Nothing waits for a pipe.** A session that was stopped does not read, and neither does a server that hangs. The limits
  above and the server's end hold then too, so neither can hold up an update for good.
- **When the session ends,** a call that still waits for an update is not done. The process ends with 0.
- **It answers itself:** `ping`, and `server/discover` with "no such method", because without an `initialize` from the session
  it could not do step 3. A list of requests on one line is refused.

**A session that opens during an update.** An error to `initialize`, or none for 30 seconds, loses the tool for as long as
that session lives. So whenever a server answers `tools/list`, the process keeps that answer and the one to `initialize` in
`~/.millryte/mcp/<tool>.json`: `{"format":1,"initialize":{...},"tools/list":{...}}`, mode 0600, whole or not at all.
On a Mac that has joined another one it is [the other Mac's](mac-agreement.md#from-the-agent-to-the-millryte-on-its-own-mac), and says so.

- **While commands must wait,** or when no server can run, it answers both from that file at once.
- **With no usable file** it answers after 5 seconds, with no tools. Codex gives a start 10 seconds.

**New tools.** Between requests it reads the journal every second. If `swaps` is not that of the list the session has, or the
session has a kept one, it asks a server for the list, and sends `notifications/tools/list_changed` only when it differs.

*Example.* An agent posts to the Floor while an update changes its store. The call waits, the new version makes the post, and
the agent sees only a slow answer. A second later its session knows the new version's tools, and Claude uses them from the
user's next message on. In the turn that was waiting it does not see them yet. This was seen with Claude Code; Codex was not
tried.

**Calls of the release before.** A session that is open during an update keeps the old arguments of a tool that it has
loaded. So each MCP tool still takes the calls of the release before, or refuses them with an error that names what is
needed now and says that nothing was done. A tool that is gone says what to use instead. An argument that a tool does
not know is always refused, never ignored. Each tool has a test that makes the calls of the release before.

#### One connection for all four

`millryte mcp` is one such process for all four tools. All of the above holds for each tool by itself: it has its own queue, its own
running call and cancel, its own kept list and its own `swaps`. **So the order holds only between calls to the same tool.** Calls to
different tools run side by side, and one that is slow or broken holds up no other.

- **A tool's name says whose it is:** `floor_`, `rulebook_`, `drafting_` or `review_`. A tool with any other beginning is not passed on.
- **`initialize`:** each server is asked for both `initialize` and `tools/list`, all at the same time and for 5 seconds at most. Then
  the session gets one answer. The introductions come one after the other, always in the order above, because a client may show only
  the beginning. If the servers answer with different protocol versions, it is the oldest.
- **`tools/list`** is then answered from what is known, at once.
- **A tool that gives no answer, or one that makes no sense,** is there with what its last version said, or not at all. The
  process looks again every 30 seconds, and says when the list has changed.
- **Only tools and `ping`.** Any other method is refused.

**The list of allowed tools** is `Contents/Resources/agent-tools.txt` in the app: a tool on each line, with its arguments and the values
of an argument that takes only certain ones, such as `review_findings change[].became=fixed|still_open`. An argument that names a file or a
folder has a mark, such as `figures[].png=<`, and a test holds those marks. The schema of a tool cannot say that. A tool that
is not on it is not shown, also not from a kept list. A call to it is refused **under the lock, by the list of the app that would do
it**, because the process can be older than the app, and an update can come between the question and the call. A tool with
nothing on the list is not started. With an app that has no such file, the Floor and the rulebook are there as on the
launcher's own list, and the desks are not: that app's desks have no MCP server.

The arguments are not looked at in each call. A tool refuses those that it does not know, and before each release a test compares every
argument and fixed value that the real tools take with the list. It cannot see what a tool does with free text. The tool's own tests have to
show that.

`floor mcp` and `rulebook mcp` stay as they are, for sessions that have them in their settings.

**What a tool's own server (`<tool> mcp`) must do:**

- Offer only tools whose name begins with its own word, all in one answer to `tools/list`.
- Refuse arguments that it does not know, also inside others: `"additionalProperties": false` in each object, and checked in the code.
- Give each argument in `inputSchema` exactly one `type`, and list the values in `enum` if only certain ones are allowed.
- Have no tool, argument or value that
  - confirms, approves, answers for the user or activates anything,
  - changes something that the user has decided, also not by replacing or withdrawing it,
  - settles a question that the user has not answered,
  - or says that new commits need no new look.

  **An agent may rewrite its own text,** such as a brief, also when the user has confirmed it. That takes the confirmation off, and the
  user is asked again. It may not touch the user's own choices: a decision, a finding they kept, an answer.

  A test in its repository calls every tool and compares all sign-offs and choices before and after. A sign-off may go because its text
  has changed. None is ever added, and no choice changes.
- Lose nothing by reading. No call is repeated, and an answer can be dropped on its way. So a tool that marks something as read can give
  it once more.
- Say where it reads or writes files, if it does, and refuse every other place.
- Keep the arguments of one tool under 5,000 bytes, which is where Codex begins to shorten them.
- Keep its introduction under **1,280 characters** if it is a desk's. Claude Code cuts all of them together at 4,096, and the Floor
  has 969 and the rulebook 558 (December 2026).

*Test.* `together::` in `tests/mcp.rs`, and `real_tools_offer_what_is_on_the_list_and_nothing_else` with the real four.

#### What is tested

`tests/mcp.rs` covers each row and rule. In a tool: `initialize` and one call must be answered in the same way
whether the server is new or has answered others before, so **nothing may live only in its memory**.

### What a tool must do

- **At its start, set close-on-exec on `MILLRYTE_LOCK_FD`.** Otherwise a program it leaves behind, such as git's
  background tidying, holds up updates.
- **Hand the lock on only to another of the four tools**, by clearing close-on-exec just before starting it.
- **Waiting commands**, between two looks: close the store, unlock, sleep. To look again: take the lock, read the
  journal, then open the store.
  1. **First:** if commands must wait, or the journal cannot be read, unlock and sleep again. There is no 60-second limit
     here. If the command's own `--timeout` runs out meanwhile, it exits with 75 and says that an update is running.
  2. If `swaps` is not `MILLRYTE_SWAPS`, or the store's version has changed: print "updated, start me again" and exit with
     0. With JSON output, add `"updated": true`. This also ends a command that began on a version that was put back.
  3. Otherwise look.
- With no `MILLRYTE_LOCK_FD`, or one that is not the lock file, do none of this.

*Example.* An update that changes the Floor's store starts while an agent runs `rulebook propose --from-post 42`. The
rulebook's call to the Floor passes, both finish, and only then does the updater get the lock. A `floor say` started
meanwhile waits, then runs on the new version.

*Test.* [`proofs/src/bin/lock.rs`](../proofs/src/bin/lock.rs) covers each row. In a tool: start a waiting command on a
scratch `MILLRYTE_HOME` in safe mode, check with `lsof` that the store is closed between looks, raise `swaps`, and
expect the message.

## 5. Safe mode

`MILLRYTE_SAFE_MODE=1` in the environment, so that everything the tool starts is in it too. Any value but empty and `0`
turns it on. It applies to **every** command, not only `serve`.

**In safe mode a tool must not:**

| Never | Because |
|---|---|
| Open the default store or anything else in its folder, or run without being told which store: by its variable, or by an option such as `--db` | A copy must not touch the real data. [How to compare](#is-it-the-default-store) |
| Start when `HOME` is not set, is empty, is not a full path or is not valid text | It cannot tell which store is the real one |
| Accept a store value that starts with `file:`, from its variable or from an option such as `--db` | SQLite can read it as an address with settings of its own, so checking it as a path proves nothing. Refuse it before anything is opened |
| Contact Allele, not even to read | A copy holds the same questions, and would prompt real sessions again |
| Write to GitHub: no review, no push | R-30 |
| Run the Floor's command | R-30 |
| Run the rulebook's command, unless `RULEBOOK_DB` is set | Without it the command would go for the real rulebook, and refuse |
| Send a sign-in link to the app, or open a browser | A copy's link is not the user's way in. Run by hand, it may still print its link to a terminal: that link opens the copy only |
| Reach the network without being asked | A trial contacts nothing (D-32). A read from GitHub that a person or command asked for is allowed |

An act that is refused says "safe mode: ..." and fails *before* it changes the store. A refused store exits with 78 from
`serve --from-app`, and with the tool's usual error elsewhere.

### Is it the default store?

In safe mode a tool refuses the default store, **and every store that would land in the default store's folder or in any
folder inside it**, whatever its name. A copy belongs somewhere else, and one rule is easier to keep than a list of names.

That folder is the one in the default path, such as `~/.floor`, after following links. If the default store itself is a
link to a file in another folder, only that file is refused, not that folder.

1. **Find where both lead**, the store that was given and the default store's folder. Follow every link, also one to a file
   or folder that is not there yet.
2. **Compare every folder on the way** to the given store that exists with the default store's folder, by device and
   inode, because a Mac can have two names for one folder. If one is the same, refuse.
3. **If the default store's folder does not exist yet**, take the deepest folder of each path that does. If they are the
   same, compare the names that are left, name by name, after turning them into upper case and then lower case, by
   Unicode's rules. If the given store's begin with the default folder's, refuse. Lower case alone is not enough: a
   Mac's disk takes `U+017F` for `s` and `U+FB02` for `fl`. Otherwise a copy given the default path on a new Mac would
   create the real store.
4. **Compare the two stores as well**, because the default store can have a second name in another folder, or be a link to
   a file in one. If both exist, compare device and inode with `stat`. If not, compare where they would land, as in
   step 3. Never open the store to compare it: closing that file drops the locks SQLite holds in the same process.
5. **If it is not clear where a path leads, refuse it.** One with `..` after a folder that does not exist yet leads
   somewhere else as soon as that folder is made.

| Tool | Store variable | Default store |
|---|---|---|
| Drafting Desk | `DRAFTING_DESK_DB` | `~/.drafting-desk/desk.db` |
| Review Desk | `REVIEW_DESK_DB` | `~/.review-desk/review-desk.db` |
| The Floor | `FLOOR_DB` | `~/.floor/floor.db` |
| The rulebook | `RULEBOOK_DB` | `~/.rulebook/rulebook.db` |

A trial runs with safe mode on, the variable set to the copy, spare ports, and `changes` false. The app therefore never
puts a trial's copy in a tool's own folder.

*Example.* `MILLRYTE_SAFE_MODE=1 review-desk post 12 ...` fails with "safe mode: nothing is posted to GitHub", and no
attempt is recorded.

*Test.* Put programs named `gh`, `git`, `floor` and `open` first on `PATH`, each of which writes a file when run, and a
socket where Allele's would be. Run every command and leave the server up for two of its sweeps. Nothing was run and
nothing connected. Then try the default store by its path, by a link to it, and with no variable. Do this with a
scratch home folder, once with a default store in it and once empty, when nothing may be created. Then give `file:` with
the default store's path, and the same with `?mode=ro` at the end, by variable and by option: each is refused like any other
store, and the default store and its folder are unchanged. In the empty home folder, try the default path in three more
forms: in other case and with such a letter, with `/System/Volumes/Data` in front, and as `~/.missing/../` and the rest.
Try another name in the default folder, one in a folder inside it, and one through a link to it: without the folder, with
it, and with a store there. Each is refused and nothing is created. A copy in `~/.floor-copy`, whose name only begins the
same, in `~/.millryte` or in a temporary folder still opens. Last, start with `HOME` not set, empty, set to `.`, and set to
bytes that are not UTF-8: each is refused.

## 6. Store versions

The version is SQLite's `PRAGMA user_version`. The app reads it through SQLite, read-only. **Not from the file's bytes**:
the newest value can still be in the `-wal` file.

**A tool, on every open, reads the version through a read-only connection first**, and closes it. A connection that can
write folds a left-over `-wal` into the store when it closes, even if it only read. If there is no store yet, it goes on to
make one.

**If that read fails because the store needs recovery**, open it for writing instead, let SQLite recover it with a first
read, and go by the number that gives. This happens when a write was cut off in a store that is not in WAL mode: the
left-over `-journal` has to be rolled back, which a read-only connection may not do. The tool still writes nothing of its
own before the check. Then:

| Found | Do |
|---|---|
| Higher than it knows | Refuse, and change nothing |
| The one it knows | Carry on, and write nothing |
| Lower | Open it for writing. For each step, or for all of them: take the write lock, read the number again, upgrade and set the new number in one transaction |

**The app and the helper** read the version in the same way, with one difference: they recover a store only while they hold
the lock alone and nobody has it open. **A trial only ever reads the real stores.** If one needs recovery, the trial is
called off as "try again later" and not as a bad version: the tool recovers its store the next time it opens it.

The refusal names both numbers and the tool, such as: `this store is version 10, and Drafting Desk 0.9.0 reads up to 9.
Nothing was changed. Update Drafting Desk.`

**Any change to what is stored raises the number**, even when no table changes (D-31). That includes a new value in an old
column, or a new meaning for one. The app decides from this number alone whether data has to go back.

*Example.* Going back from Floor 0.5.0 (store 5) to 0.4.0 (store 4) without putting the data back: `floor brief` refuses,
and the store and its `-wal` are the same to the byte. The one exception is a store that had to be recovered first.

*Test.* Raise `user_version` by one in a copy, hash the file, run a read, a write, `serve` and `mcp`, and hash it again.
Do it once more with a `-wal` left by a program that was killed, and hash both files.
Then kill a program in the middle of a large write to a store that is not in WAL mode, so that a `-journal` is left. A tool
that knows the version opens it, with no half-written rows. One that does not refuses it.

## 7. The sign-in link

The app has a named service, `au.com.deverge.millryte.links`, that macOS gives to the app's own launchd job and to no
other running program. A tool reaches it with XPC and requires this of the other side:

```
anchor apple generic and identifier "au.com.deverge.millryte"
and certificate 1[field.1.2.840.113635.100.6.2.6] exists
and certificate leaf[field.1.2.840.113635.100.6.1.13] exists
and certificate leaf[subject.OU] = "X5QKPRCC72"
```

That is Apple's chain, a Developer ID certificate, this company, and this one program. The name and the requirement are
**built into each tool**. They never come from the start line or the environment.

> **The trap.** macOS checks the messages a program *receives*, not the ones it sends. A link in the first message reaches
> whoever holds the name, and the refusal comes afterwards. The proof shows this happening. So the link is only ever the
> reply to a message that has been checked.

```mermaid
sequenceDiagram
  participant A as The app
  participant T as The tool
  A->>T: Standard input: {"open":"<ticket>"}
  T->>T: Set the requirement, then connect
  T->>A: XPC: ticket, tool. No secret
  A->>A: Did I give this tool this ticket, in the last 10 seconds?
  A->>T: XPC: want = ticket
  Note over T: macOS has checked this message
  T->>A: XPC reply: link
  A->>A: Is it this tool's own address?
  A->>A: Open it through macOS, not the open command
```

**The tool**

- Makes a new one-time token for each `open`. It works once, for 60 seconds, and is kept in memory only.
- Replies with the link only to a dictionary whose `want` is the ticket. If it could not hand the link over, because of an
  error or because 5 seconds have passed, it drops the token and writes one line to standard error, without the link.
- **When it has replied with the link, keeps the connection open until 5 seconds after its first message.** The app can
  hear of the closing before it gets the reply, and the link is then lost. A send barrier does not prevent that. After an
  error it may close at once.
- With `--from-app`, never prints a link or opens a browser, even when its output is a terminal.
- Never returns a link from `status`, `/health`, an MCP tool or any command.

**The app**

- Accepts one link for each ticket, and only `<address>/` or `https://<hostname>/`, then optionally `#` and up to 200 of
  `A-Z a-z 0-9 = _ -`. Otherwise an agent could have it open any page.
- Is signed with the hardened runtime and none of its exceptions. Otherwise another program could run inside it.
- Is the only program with this identifier. The launcher, the helper and the `millryte` command each have
  their own: the app's, then `.launcher` (the MCP process too), `.helper` and `.command`. `millryte dev` is part of the command.
- Uses only the table it was built with, and checks that its bundle is signed by us: the whole bundle, by the requirement
  above, before it registers, listens or starts a tool. Otherwise it ends. macOS checks only the program for the tool.
- Opens the tool's plain address when no link comes within 10 seconds of the click, and says so in its log and in the menu,
  without the link.
- Runs from a launch agent in its bundle (`SMAppService.agent`), because only that can name a service and be kept running.
  `SMAppService.mainApp` takes no settings.

| Tool | Link | It gives |
|---|---|---|
| Drafting Desk | `<base>/#auth=<token>` | The sign-in |
| Review Desk | `<base>/#sign-in=<token>` | The sign-in |
| The Floor | `<base>/#sign-in=<token>` | The sign-in |
| The rulebook, no passphrase yet | `<base>/#setup=<token>` | The right to set the passphrase, once (D-37) |
| The rulebook, otherwise | `<base>/` | Nothing. The passphrase does the rest |

`<base>` is `https://<hostname>` when there is one, and `address` otherwise.

*Example.* The user clicks Open on Drafting Desk. The app writes `{"open":"9f2c"}`, the desk says hello with `9f2c`, the app
asks for it, and the reply is `http://drafting-desk.localhost:7341/#auth=<token>`. The browser opens, signed in.

*Test.* [`proofs/src/bin/link.rs`](../proofs/src/bin/link.rs): the signed app gets the link. Six others do not: a program
with no certificate, the launcher, the MCP process, `millryte dev`, the app's identifier with a development certificate, and
the app's program in a bundle that somebody else has signed. In a tool, without the app: send `open`, then search its output, its errors, `/health` and every command for
the token.

**The limit** is the one the desks already state. It stops an agent signing off by accident or with one command, not a
program that sets out to control the screen, or to replace the tool.

## 8. No app

Without `--from-app`, `MILLRYTE_LOCK_FD` and `MILLRYTE_SAFE_MODE`, a tool behaves as it did before this agreement: same
commands, output, exit codes and store. `serve` takes its own port on `127.0.0.1` only, accepts `127.0.0.1`, `localhost`
and `--hostname` ([limited in safe mode](#which-address-a-tool-accepts)), does not redirect, and gives its link to a
terminal and to nothing else. It does not look for the app.

**Three rules hold with or without the app**, and win over that, because the design asks for them everywhere:

| Rule | From |
|---|---|
| A newer store is refused, with nothing changed | D-31 |
| Every change on a page needs the sign-in, or the passphrase | D-63 |
| A first passphrase needs the one-time link, printed to a terminal | D-37 |

`GET /health` and `POST /use` also exist without the app.

*Example.* `floor serve` in a terminal prints `http://127.0.0.1:4777` as today, with a sign-in link under it. Its output
sent to a file has no link, and the page is read-only.

*Test.* The tests the tool had before pass unchanged, apart from any that contradict those three. Start `serve` by hand with
standard input closed, and it stays up.

## Limits

- **Agents run as the user.** One can set these variables, hold the lock, or start a tool with a start line of its own.
  The agreement stops accidents and single commands.
- **The check on the app's signature is only as good as the signing key.** On a Mac where the company's Developer ID key can
  be used without asking, any program running as the user, an agent included, can sign one with the app's identifier and
  so get a link. Users' Macs do not have the key.
- **An open session keeps the arguments of a tool it has loaded,** also when it is told of a change. New tools
  work from the user's next message on, not in a turn that is still going on. Seen with Claude Code. Codex was not tried.
- **The first session ever, opened while a store is being changed,** has no tools of that tool until the update is over.
- **A command started by its full path**, not through the launcher, holds no lock. The updater finds it only if it has the
  store open at that moment.
- **`serve` run by hand through the launcher** holds the lock for as long as it runs, and so delays an update that changes
  a store. The menu names it.
- **Until sign-ins are kept on disk** they end when a tool restarts, as today. After an update the user clicks the tool in the menu again.
- **Files outside the stores** are not backed up or copied. They stay where they are.

## Changing this agreement

Adding a field or a line that a tool may ignore keeps the version. Anything else raises `agreement`, here first, then in
the tools and the app in one release (D-3).
