# The agreement between the app and its tools

How Millryte runs Drafting Desk, Review Desk, the Floor and the rulebook. This is version **1**.

- It says **how**. The design says why; `D-` and `R-` numbers point there.
- *Must* means a test fails without it. "The app" includes its update helper unless a line says otherwise.
- What each tool has to change: [Drafting Desk](tools/drafting-desk.md), [Review Desk](tools/review-desk.md),
  [the Floor](tools/floor.md), [the rulebook](tools/rulebook.md).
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
| [8. No app](#8-no-app) | As today, plus the sign-in and refusal rules |

## The start line

The app runs `<tool> serve --from-app` with no other option, and writes one line of JSON to its standard input:

```json
{"agreement":1,"ports":[3,4],"address":"http://floor.localhost:4777","hostname":null,"changes":true,"end_sign_ins":false}
```

| Field | Meaning |
|---|---|
| `agreement` | This document's version. A tool that does not know it exits with 64 |
| `ports` | File numbers of two open listeners: `127.0.0.1` first, then `::1`, on the same port |
| `address` | The tool's own address. Always plain `http`, with the port |
| `hostname` | The local name behind the proxy, such as `app.floor.local`, or `null` while names are off (D-63) |
| `changes` | `false`: refuse every change made on the page, and start nothing that writes by itself |
| `end_sign_ins` | `true`: forget every sign-in kept from an earlier run (D-44). Nothing to do while sign-ins live in memory |

Later lines are sent while the tool runs. A tool ignores fields it does not know, and a line that is not JSON.

| Line | What the tool does |
|---|---|
| `{"changes":false}` or `{"changes":true}` | Refuses or accepts changes from now on. Refused: `503`, `Retry-After: 5`, "updating, try again in a moment" |
| `{"open":"<ticket>"}` | Sends a sign-in link to the app ([part 7](#7-the-sign-in-link)) |

A changed port, address or name means a restart, not a line.

**What `serve --from-app` exits with:** `0` when standard input ended. `64` when the start line or a listener is wrong,
`78` when the store is refused (parts 5 and 6). The app does not retry 64 or 78, and shows the last line of standard
error. Anything else is a crash, and so is 0 when the app did not close the pipe.

**The environment.** The app sets `PATH` to the user's own (D-44), and removes `MILLRYTE_LOCK_FD`, `MILLRYTE_SAFE_MODE`
and the four store variables before it adds the ones it means.

## 1. Ports and names

**The app** binds `127.0.0.1:<port>` and `[::1]:<port>`, both or neither, and keeps them for as long as it runs. It
passes copies to the tool. While the tool is stopped it answers on them itself, with `503` and "not running".

**The tool**, before it starts any thread or program:

1. Calls `listen` on each number. macOS cannot be asked whether a socket is listening, and this fails on one that cannot.
2. Checks that each has a loopback address, and that both have the port in `address`.
3. Sets close-on-exec on each. Otherwise `gh` or `git` keeps the port after the tool has gone.
4. Sets the blocking mode it needs, **on the listener and on every accepted connection**. The app and the tool share the
   socket and so its mode, and on macOS an accepted connection copies it.

It opens no listener of its own, and serves both the same way.

**Names.** `<tool>` is `drafting-desk`, `review-desk`, `floor` or `rulebook`. Compare the whole `Host`, ignoring case.

| `Host` | `GET`, `HEAD` | Anything else |
|---|---|---|
| The one in `address` | Answered | Answered if `Origin` is `address` |
| `hostname`, when given | Answered | Answered if `Origin` is `https://<hostname>` |
| `127.0.0.1`, `localhost` or `[::1]`, with the port | `307` to `address` with the same path and query, and `Cache-Control: no-store` | `403` |
| Any other | Refused, as today | Refused, as today |

`307` and not `301`: a browser remembers a `301`, and would still follow it when the tool runs without the app.

**Every change needs the sign-in** (D-63, R-27), at every address, with or without the app. A change is any request that
is not `GET` or `HEAD`, except trading a sign-in link, unlocking the rulebook, and `POST /use`.

*Example.* `curl -i http://127.0.0.1:4777/wall` gives `307` and `Location: http://floor.localhost:4777/wall`.

*Test.* Play the app as [`proofs/src/bin/ports.rs`](../proofs/src/bin/ports.rs) does. Ask both addresses for each row of
the table. Kill the tool with SIGKILL and check that the port was never free. Start it with a long-running child and check
that the child holds neither listener.

## 2. Stopping

The app holds the only write end of the pipe to the tool's standard input. It sends no signal in the usual case.

| Step | Who | What |
|---|---|---|
| 1 | App | Closes the pipe, or dies |
| 2 | Tool | Takes no new requests, finishes the one it is answering for up to 3 seconds, closes its store, exits with 0 |
| 3 | App, if it lives | After 5 seconds sends SIGTERM, and 2 seconds later SIGKILL, to that process id only |
| 4 | macOS, if the app died | Ends what is left of the app's process group |

- **Only with `--from-app`.** Run by hand, a tool must not end because its standard input did.
- **The tool stays in the app's process group.** It must not call `setsid` or `setpgid`, or step 4 misses it.
- **The app sets close-on-exec on every write end.** If one leaks into the next tool, neither notices the app dying.

*Example.* `kill -9` the app: the four tools are gone within 5 seconds, then macOS starts the app, which starts them.

*Test.* Close the pipe during a slow request: the answer arrives whole and the exit code is 0. The proofs kill an app with
two tools (`ports`), and an app whose child ignores everything (`link`).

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
| `store.version` | Read from the open store, for each answer. Never the number the program was built with |
| `store.counts` | Rows, by name. Each tool's list says which. A name keeps its meaning for good; new ones may be added |
| `last_use` | When a person last typed or clicked on a page. `null` if not since this start |
| `unsent` | Whether a page last reported text that has not been sent |

It holds no link, token, or anything a person or agent wrote.

**`POST /use`** is how a page reports use: `{"unsent": true}`, on typing or clicking, at most once a minute, and once when
the text is sent or cleared. An open tab that refreshes itself is not use. It needs the right `Host`, `Origin` and JSON,
but no sign-in, because it changes no record. The answer is `204`. The app keeps the last value it saw across a restart.

**The app's side.** It asks both addresses every 10 seconds and waits up to 5. Three misses in a row count as a crash. A
tool is healthy when `status` is `ok`, and `tool`, `version` and `safe_mode` are what the app expects.

**In a trial** the app runs the *current* version on the copy first, then the new one on the same copy. Every count both
report must match (D-32). It compares nothing with the real store, which agents keep writing to.

*Test.* Change `user_version` in a copy under a running tool, and see the answer change. Make the store unreadable, and
get `503`.

## 4. The lock and the journal

| | `~/.millryte/lock` | `~/.millryte/journal.json` |
|---|---|---|
| Holds | Nothing. It is only ever locked | Where an update has got to |
| Written by | Nobody | The app, until it hands over. Then the helper, until Done. **Never a tool or a command** |
| Read by | - | App, helper, launcher, waiting commands |
| Made by | Whoever first needs it, mode `0600` | The app. No file means no update |
| Never | Deleted, renamed or replaced: a new file is a second lock | Written in place: write a new file, `F_FULLFSYNC`, rename, sync the folder |

The lock is `flock`, always tried without blocking, every 100 ms. macOS frees it when the last process holding that open
file ends, however it ends. `MILLRYTE_HOME` moves the folder, and is obeyed in safe mode only.

### The journal

```json
{"format":1,"state":"holding","updates":12,"from":"1.2.0","to":"1.3.0","stores":[{"tool":"floor","from":4,"to":5}]}
```

`updates` counts the updates that finished. It goes up when Done is written for one that stayed, and not for one that was
called off or put back. `stores` lists only the stores whose version changes. **Clearing the journal means writing
`none` and keeping `updates`**, never deleting the file: a command that waited through the update still has to see it.

| `state` | In the design's table | Commands, if `stores` is empty | Commands, if it is not |
|---|---|---|---|
| no file, `none`, `trying` | Nothing, or trying on a copy | Run | Run |
| `holding`, `backing_up`, `ready` | Holding, backing up, ready to swap | Run | **Wait** |
| `swapped`, `going_back` | Swapped not checked, going back | Run | **Wait** |
| `done` | Done | Run | Run |
| Anything else, another `format`, or not JSON | - | **Wait** | **Wait** |

### Who holds the lock

| Who | How | When |
|---|---|---|
| A command, through the launcher | Shared | While it runs |
| A waiting command (`inbox --wait`, `report --in`) | Shared | Only while it looks |
| The MCP process | Shared | Only while a call runs |
| A tool the app started | Not at all | The app stops all four before it asks for the lock |
| The app, then the helper | Alone | From `holding` to Done, only when a store changes version |

**The updater** writes `holding` *before* it asks for the lock, or new commands would keep it out. Then it stops the four
tools, tries for 30 seconds, and asks macOS which programs have a store open (`proc_listpidspath`). That finds a Floor
process older than the app, which holds no lock. If any step fails it clears the journal and starts the tools again.

**Handing over.** macOS starts the helper, so it is not the app's child and inherits nothing. The app sends it the open
lock file over a Unix socket (`SCM_RIGHTS`), waits for the answer, then quits. If the helper dies the lock is free until
macOS starts it again. The journal keeps commands out meanwhile, which is why both are needed.

### The launcher

1. If `MILLRYTE_LOCK_FD` names an open file that *is* the lock file (same device and inode), this command was **handed the
   lock** by one that holds it. The variable without the open file proves nothing.
2. Open the lock file and take it, shared. Do this also when it was handed on, so each command has its own to let go of.
3. Read the journal, **after** taking the lock. If commands wait and the lock was not handed on, let go and go back to 2.
4. After 60 seconds, exit with 75 and say why. The tool has not started.
5. Otherwise become the tool, with the lock file open and its number in `MILLRYTE_LOCK_FD`. Arguments, folder and input
   are unchanged.

**`<tool> mcp` is different**, because it runs for days. The launcher becomes the session's MCP process (D-36) without
taking the lock. That process opens the lock file once, and its server inherits it through `MILLRYTE_LOCK_FD`. For each call
it does steps 2 to 4, then unlocks when the answer is out. The server keeps its store open between calls, so the process
also stops it when the journal makes commands wait, and starts it again for the next call.

### What a tool must do

- **At its start, set close-on-exec on `MILLRYTE_LOCK_FD`.** Otherwise a program it leaves behind, such as git's
  background tidying, holds up updates.
- **Hand the lock on only to another of the four tools**, by clearing close-on-exec just before starting it.
- **Waiting commands**, between two looks: close the store, unlock, sleep. To look again: take the lock, read the
  journal, then open the store.
  - `updates` or the store's version has changed: print "updated, start me again" and exit with 0. With JSON output, add
    `"updated": true`.
  - Commands must wait: unlock and sleep again. There is no 60-second limit here.
- With no `MILLRYTE_LOCK_FD`, or one that is not the lock file, do none of this.

*Example.* An update that changes the Floor's store starts while an agent runs `rulebook propose --from-post 42`. The
rulebook's call to the Floor passes, both finish, and only then does the updater get the lock. A `floor say` started
meanwhile waits, then runs on the new version.

*Test.* [`proofs/src/bin/lock.rs`](../proofs/src/bin/lock.rs) covers each row. In a tool: start a waiting command on a
scratch `MILLRYTE_HOME` in safe mode, check with `lsof` that the store is closed between looks, raise `updates`, and
expect the message.

## 5. Safe mode

`MILLRYTE_SAFE_MODE=1` in the environment, so that everything the tool starts is in it too. Any value but empty and `0`
turns it on. It applies to **every** command, not only `serve`.

**In safe mode a tool must not:**

| Never | Because |
|---|---|
| Open the default store, or run without its own store variable set | A copy must not touch the real data. Compare device and inode, so a link does not get past |
| Contact Allele, not even to read | A copy holds the same questions, and would prompt real sessions again |
| Write to GitHub: no review, no push | R-30 |
| Run the Floor's command | R-30 |
| Send a sign-in link, or open a browser | A copy's link is not the user's way in |
| Reach the network without being asked | A trial contacts nothing (D-32). A read from GitHub that a person or command asked for is allowed |

An act that is refused says "safe mode: ..." and fails *before* it changes the store. A refused store exits with 78 from
`serve --from-app`, and with the tool's usual error elsewhere.

| Tool | Store variable | Default store |
|---|---|---|
| Drafting Desk | `DRAFTING_DESK_DB` | `~/.drafting-desk/desk.db` |
| Review Desk | `REVIEW_DESK_DB` | `~/.review-desk/review-desk.db` |
| The Floor | `FLOOR_DB` | `~/.floor/floor.db` |
| The rulebook | `RULEBOOK_DB` | `~/.rulebook/rulebook.db` |

A trial runs with safe mode on, the variable set to the copy, spare ports, and `changes` false.

*Example.* `MILLRYTE_SAFE_MODE=1 review-desk post 12 ...` fails with "safe mode: nothing is posted to GitHub", and no
attempt is recorded.

*Test.* Put programs named `gh`, `git`, `floor` and `open` first on `PATH`, each of which writes a file when run, and a
socket where Allele's would be. Run every command and leave the server up for two of its sweeps. Nothing was run and
nothing connected. Then try the default store by its path, by a link to it, and with no variable.

## 6. Store versions

The version is SQLite's `PRAGMA user_version`. The app reads it through SQLite, read-only. **Not from the file's bytes**:
the newest value can still be in the `-wal` file.

**A tool, on every open, before it writes anything** (setting the journal mode is a write):

| Found | Do |
|---|---|
| Higher than it knows | Refuse, and change nothing |
| The one it knows | Carry on, and write nothing |
| Lower | Take the write lock, read it again, upgrade and set the number in that one transaction |

The refusal names both numbers and the tool, such as: `this store is version 10, and Drafting Desk 0.9.0 reads up to 9.
Nothing was changed. Update Drafting Desk.`

**Any change to what is stored raises the number**, even when no table changes (D-31). That includes a new value in an old
column, or a new meaning for one. The app decides from this number alone whether data has to go back.

*Example.* Going back from Floor 0.5.0 (store 5) to 0.4.0 (store 4) without putting the data back: `floor brief` refuses,
and the file is the same to the byte.

*Test.* Raise `user_version` by one in a copy, hash the file, run a read, a write, `serve` and `mcp`, and hash it again.
There is also no `-wal` file left behind.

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
- Replies with the link only to a dictionary whose `want` is the ticket. On any error, or after 5 seconds, it drops the
  token and writes one line to standard error, without the link.
- With `--from-app`, never prints a link or opens a browser, even when its output is a terminal.
- Never returns a link from `status`, `/health`, an MCP tool or any command.

**The app**

- Accepts one link for each ticket, and only `<address>/` or `https://<hostname>/`, then optionally `#` and up to 200 of
  `A-Z a-z 0-9 = _ -`. Otherwise an agent could have it open any page.
- Is signed with the hardened runtime and none of its exceptions. Otherwise another program could run inside it.
- Is the only program with this identifier. The launcher, the MCP process, the helper and the `millryte` command each have
  their own.
- Runs from a launch agent in its bundle (`SMAppService.agent`), because only that can name a service and be kept running.
  `SMAppService.mainApp` takes no settings.

| Tool | Link | It gives |
|---|---|---|
| Drafting Desk | `<base>/#auth=<token>` | The sign-in |
| Review Desk | `<base>/#sign-in=<token>` | The sign-in |
| The Floor | `<base>/#sign-in=<token>` | The sign-in |
| The rulebook, no passphrase yet | `<base>/#setup=<token>` | The right to set the passphrase, once (D-37) |
| The rulebook, otherwise | `<base>/` | Nothing. The passphrase does the rest |

`<base>` is `https://<hostname>` while names are on, and `address` otherwise.

*Example.* The user clicks Open on Drafting Desk. The app writes `{"open":"9f2c"}`, the desk says hello with `9f2c`, the app
asks for it, and the reply is `http://drafting-desk.localhost:7341/#auth=<token>`. The browser opens, signed in.

*Test.* [`proofs/src/bin/link.rs`](../proofs/src/bin/link.rs): the signed app gets the link. Five others do not: a program
with no certificate, the launcher, the MCP process, `millryte dev`, and the app's identifier with a development
certificate. In a tool, without the app: send `open`, then search its output, its errors, `/health` and every command for
the token.

**The limit** is the one the desks already state. It stops an agent signing off by accident or with one command, not a
program that sets out to control the screen, or to replace the tool.

## 8. No app

Without `--from-app`, `MILLRYTE_LOCK_FD` and `MILLRYTE_SAFE_MODE`, a tool behaves as it does today: same commands, output,
exit codes and store. `serve` takes its own port on `127.0.0.1` only, accepts `127.0.0.1`, `localhost` and `--hostname`,
does not redirect, and gives its link to a terminal and to nothing else. It does not look for the app.

**Three things do change without the app**, because the design asks for them everywhere:

| Change | Tools | From |
|---|---|---|
| A newer store is refused, with nothing changed | Drafting Desk; the others already refuse | D-31 |
| Every change on the page needs the sign-in | Review Desk, the Floor | D-63 |
| The first passphrase needs the one-time link, printed to a terminal | The rulebook | D-37 |

`GET /health` and `POST /use` also exist without the app.

*Example.* `floor serve` in a terminal prints `http://127.0.0.1:4777` as today, now with a sign-in link under it. Its output
sent to a file has no link, and the page is read-only.

*Test.* The tool's present tests pass unchanged, apart from those three. Start `serve` by hand with standard input closed,
and it stays up.

## Limits

- **Agents run as the user.** One can set these variables, hold the lock, or start a tool with a start line of its own.
  The agreement stops accidents and single commands.
- **A command started by its full path**, not through the launcher, holds no lock. The updater finds it only if it has the
  store open at that moment.
- **`serve` run by hand through the launcher** holds the lock for as long as it runs, and so delays an update that changes
  a store. The menu names it.
- **Until sign-ins are kept on disk** they end when a tool restarts, as today. After an update the user clicks Open again.
- **Files outside the stores** are not backed up or copied. Review Desk's evidence files stay where they are.

## Changing this agreement

Adding a field or a line that a tool may ignore keeps the version. Anything else raises `agreement`, here first, then in
the tools and the app in one release (D-3).
