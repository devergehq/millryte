# The app

How the menu-bar app is put together. What it agrees with the tools is in [tool-agreement.md](tool-agreement.md).

## The programs

| Program | What it is | In the bundle |
|---|---|---|
| `millryte-app` | The menu-bar app: `Contents/MacOS/Millryte` | Yes |
| `millryte` | The command: the state of every tool, start, stop, restart, and a new version from a file | Yes |
| `launcher` | What the commands on PATH start. The app copies it to `~/.millryte/launcher` | Yes |
| `millryte-helper` | Finishes an update, or takes it back. The app copies it out, and macOS runs the copy as a job of its own | Yes |
| `headless` | The app without its menu, for tests and for trying a tool | No |
| `stand-in` | A small tool that follows the agreement, and misbehaves when told to | No |

## How macOS runs it

The bundle holds a launch agent, which the app registers with `SMAppService.agent` the first time it is opened. From then
on macOS starts it at login. It starts it again after a crash, and leaves it down after exit code 0, which is how Quit works.
Opened by hand, the app only asks macOS to start that job, and ends. So macOS is always watching the one that runs.

## Where the app has to be

In Applications: `/Applications`, or the one in the user's home. **Anywhere else it only asks** (`src/place.rs`). It starts no
tool, registers nothing, and writes no file before the user says so, not even a log.

| In the two Applications folders | The window says | It offers |
|---|---|---|
| No Millryte | Millryte needs to be in your Applications folder. | Move to Applications, Quit |
| One that is signed by us and whole, of any version | Millryte is already in your Applications folder. | Open the Installed One, Quit |
| Something else called `Millryte.app` in `/Applications`, also a link or one on a read-only disk | Something else in your Applications folder is called Millryte. | Quit |

- **It never replaces what is there.** That is the work of the updates, which know the rules for the data. If one appears
  between the question and the click, the window asks again, about that one.
- **It moves a copy**, checks its signature, and only then gives it its name. If anything fails, the window says why, and
  nothing is left in Applications. **The copy that was downloaded stays in Downloads**, because macOS may not say
  where the opened one is. Opening it again only shows the second window, and it can be thrown away.
- **It never leads back to the same window.** Before it opens the installed one, it checks that one again and takes the mark
  of a download off it. With that mark macOS runs an app from the temporary path, also in Applications, unless the
  Finder has moved it there. If that is not possible, or macOS does not start it, a window says what helps.
- **A copy that is not signed by us, or was changed, is not moved.** A window says so before anything else.
- `Millryte --draw-windows <folder>` in the bundle makes pictures of the windows without showing them.

**Why:** macOS may run an app that was downloaded and not moved from a temporary, read-only path. Its start at login and the
commands on PATH would point there, and an update could not replace it. A disk image has the same problem.

A test copy may be in any folder that can be written to. Anywhere else it ends and says so, without a window.

## Starting, watching and stopping a tool

One thread looks after each tool (`src/tool.rs`). The table of tools is `resources/millryte.json`,
and it is built into the app.

| What happens | What the app does |
|---|---|
| The tool crashes, or fails three health checks | Starts it again after 1 second, then 2, 4 and 8 |
| Five failures in ten minutes | Stops trying, and says so in the menu until the user starts it |
| It exits with 64 or 78 | Does not try again, and shows the last line of its standard error |
| Another program has its port | After 15 seconds says so, with its name if a helper can find it, and keeps trying |
| The user stops it | Answers "not running" on its port, until it is started or the app starts again |

The table names the version each tool must report, and one that reports another is not healthy. `scripts/bundle-mac.sh`
fills the versions in: it asks each tool it bundles, builds the app with that table, and stops if a tool is missing or does
not say. `Contents/Resources/millryte.json` is a copy for people and scripts. The app does not read it. The table in this repository names none, so without a bundle any version is healthy.

The app never asks macOS about other programs itself. A question about one that is stuck in the kernel gets the one who asks
stuck too. `millryte port-holder <port>` asks, as a process of its own, and the app stops waiting for it after 3 seconds.

Every program is started in `src/spawn.rs`, and nowhere else: it is what keeps one tool's pipe and ports out of the next.

Logs are in `~/.millryte/logs`: `<tool>.log` is the tool's standard error, with the app's own lines about it between, and
`app.log` is the app's.

## Updates

In `src/update/`. An update begins only with a click in the menu ([below](#finding-a-new-version)). What holds between
the app, its helper and the tools is in [part 4 of the agreement](tool-agreement.md#4-the-lock-and-the-journal).

| Step | What happens | If it fails |
|---|---|---|
| Look | macOS must run the helper: it is started once, with nothing to do, and takes its job away. Before anything is copied | Says that Millryte is switched off, if macOS lists it as off. Otherwise says what macOS answered. Both lead to Login Items |
| Try | Copies each store into `~/.millryte/trial`, runs the current version of each tool on its copy, then the new one. Safe mode, spare ports. Each must answer, and count the same rows | The copies are deleted. Says whether the new version is bad, or to try again later |
| Hold, only if a store changes version | Commands wait, the tools stop, the app takes the lock, and looks until nobody has these stores open. 30 seconds in all | Lets everything go, starts the tools again, and names the program that was in the way |
| Hand over | The helper says that it is ready, the app signs the journal over and quits | As above, and the helper's job is removed |
| Back up, swap | The helper copies each store that changes, and exchanges the two apps in one step | The old app is started again |
| Check | The new app and its tools must be healthy for 30 seconds without a break, within two minutes, each with the same process all the time. Time asleep does not count, and a look that fails while the Mac sleeps is taken again, up to four minutes awake in all. The tools refuse changes until then | Goes back: the old app, and the backup of each store that changed |
| Done | The old app is deleted, and the helper removes itself | It is done again at the next start of the helper |

A crash at any step, of the app, the helper or the Mac, leads on from that step. `tests/program.rs` kills them at each
one, and loses the helper for good at each one, while an agent writes.

| File | What it does |
|---|---|
| `begin.rs`, `handover.rs` | The app's part, up to the signature |
| `helper.rs`, `src/bin/helper.rs` | Everything after it, from whichever step the journal names |
| `swap.rs`, `healthy.rs`, `restore.rs` | The exchange, the check, and putting a store back |
| `again.rs` | Gives macOS the helper's job again when it is gone |
| `message.rs` | The helper's one message, for when no app can say what is in the way |
| `power.rs` | No update on battery power below 20% |
| `offers.rs`, `release.rs`, `fetch.rs` | Finding, getting, checking and offering a new version |
| `news.rs`, `src/bin/app/notify.rs` | What a notification says after an update, and showing it |
| `words.rs` | Every text about a new version and about an update that is over, or could not begin |

- **A tool that does not work already** does not stop an update. If its current version does not run on its copy, only the
  new one is tried, on a fresh copy, and it need not work. Afterwards the menu names the tool as not checked. If the update
  changes how that tool's data is stored, the user has to agree first. That is also so if the new version does not run on
  the copy either, because then nobody knows. Going back puts such a store back only if its version has changed.
- **A store that cannot be copied does stop it.** The menu names the tool, and nothing was changed. This is a limit of the
  first release.
- **How it ended** is in `~/.millryte/update-result.json`. The app reads it at its start and after the check, and
  once more when the helper has closed the update. Nothing waits for this file: if it cannot be written, the helper tries again
  for ten seconds once the app and the tools run. It can be missing, and then the menu says nothing. That a tool was not checked is said until it runs, and
  for a day at most.
- **A notification says it, too:** that a version is installed, with the tools that changed; that it did not work, and which one
  runs again; or that it was not installed after a click. A click on it opens the menu, but only once macOS has brought
  the app to the front: that would close it again. There is one for each update, also
  across restarts: `~/.millryte/update-news.json` has what was told, and which versions the tools had before. "No data was
  lost" is only said if the helper has written that every store holds what it held before.
- **macOS asks for permission when there is something to say for the first time**, and never before. Until the user has answered,
  and if the answer is no, the menu says the same for a day, with "Notifications are off. Turn them on…" below it, which opens
  System Settings. If the user allows them there, the notification comes within seconds. macOS can also refuse without asking,
  as it does for an app in /tmp. A test copy never asks. It writes its news to `logs/news.log`,
  unless its bundle has the file `Contents/Resources/test-notify`, as those of `scripts/show-update.sh` do.
- **What a store held before its backup was put back** is kept beside the backup. The menu shows it in the Finder, and
  `helper.log` and `millryte status` give the path.
- **Whether macOS lists Millryte as switched off** comes from `launchctl print-disabled`. It is not known yet whether the
  switch under Login Items is in that list.

- In a trial, a new program gets two minutes for its first answer. macOS checks it at its first start, which has taken
  tens of seconds.
- Before anything is copied, and again before anything is held, the disk must have room for twice the copies and 100 MB.
- The copies and the backups can be read by the user only. The last five backups are kept, in `~/.millryte/backups`. One from leaving
  another Mac also stays until each tool in it has run: see "Old records".
- A trial's tools are not among the app's tools, so the menu and `millryte status` cannot show one. If what such a tool says
  holds an address, it is left out.
- A wrong answer counts once it has lasted 10 seconds. A tool may answer before its store is open.
- **At every start**, before ports and tools, the app clears the journal and deletes what a trial left. If the journal is
  not its own to clear, it starts no tool and says why. If clearing fails, it tries again in the background.
- A tool that a dead app's trial left running is ended at the next start. It is known by its name and by the copy it has
  open, not by its number alone.
- **When it quits**, it clears a journal of its own first, and deletes the copies last. From the first of these on, nothing
  can write the journal any more, so an update that is going on cannot make commands wait again.
- A store is only ever opened through SQLite. To read one in WAL mode that nobody has open, SQLite makes an empty `-wal` and
  a `-shm` beside it. The store itself stays the same to the byte.

`lock.rs` and `journal.rs` are for the launcher and the update helper too. `look.rs` finds who has a store open, through
`millryte store-holders`, a process of its own for the same reason as `port-holder`. What may only be done while nobody has
a store open asks for a `Quiet`, and only a look with the lock held alone gives one. `sessions.rs` finds whose such a program
is, through `millryte whose`, only for the text.

### Finding a new version

**Only an app that was built with `scripts/bundle-mac.sh --release` does this.** One that you build yourself never looks
for a version and never replaces itself.

| | |
|---|---|
| When | A minute after the start, and every six hours. Time asleep counts. Again after ten minutes if there was no connection, and after an hour if a look failed in another way |
| Which hosts | `github.com`, one request, of which only the redirect is read: it names the newest version. For a newer one also `release-assets.githubusercontent.com`, where GitHub keeps the files. No other host, whatever a redirect says |
| What a request says | "Millryte", and nothing about you, your Mac or your version. No cookies. The settings and proxy that you have for curl are not used |
| What it gets | `Millryte-v<version>-macos.zip` and the same name with `.sha256`. Two requests to each host, once for each version |
| What is checked | The sum. That every part is as it was signed, by Deverge. That it is the version that the release says, and newer than this one |
| What you see | "Install Millryte ..." in the menu. Nothing more while there is nothing newer or no internet |
| When you ask | "Check for updates…" in the menu, or `millryte check`. It asks at once, also just after another look, and always says what it came to |

- **A release that is marked as a pre-release is not found.** GitHub leaves it out.
- **From a file:** `millryte update <file>`, with its `.sha256` beside it. It gets the same checks and waits in the menu too.
  The command makes a copy for the app, because macOS may not let the app read where the file is.
- **One version waits at most.** Of two the newer one stays, and the other is deleted. It is checked again at each start.
- **A version that did not work here is not offered again,** neither as a download nor as a file. The next one is. "Check for
  updates…" says why it did not work, and "Try Again" there offers it once more. That is kept in `~/.millryte/update-again`
  until the next update has ended, so a version that fails again is as before.
- **A look that you ask for counts as any other:** the next one by itself is counted from it. While an update is going on, nobody
  is asked, and the menu entry is grey. It is also grey during a look. What failed is never said as "the newest version".
- **`millryte check`** ends with 0 if it got an answer: this is the newest version, a newer one waits, or there is none yet. It
  ends with 1 if it could not find out, or if the version it found cannot be had.
- **After an update that was refused or put off,** the version stays and is offered again, also one from a file.
- **A download that does not pass the checks** is said in the menu, and not tried again before the next start, unless you ask for it.
- The app that waits is `~/.millryte/update/Millryte.app`. `~/.millryte/download` is only used meanwhile.

To see all of it in the menu, on a copy marked TEST with releases on this Mac: `scripts/show-update.sh`. It needs the
signing identity, and it is visible: a menu-bar icon, and perhaps macOS's note about a background item.

To try the tools of another table on copies: `cargo run --bin headless -- table.json --try new.json`. Each tool in both
tables then needs `"store": { "variable": "FLOOR_DB", "path": "/tmp/my-test/floor.db" }`.

## The commands on PATH

`src/bin/launcher.rs` is the program behind `drafting-desk`, `review-desk`, `floor`, `rulebook` and `millryte`. What it does is in
[part 4 of the agreement](tool-agreement.md#the-launcher). `src/commands.rs` is the app's half: it writes the launcher and
the link to the app, and notices a command that was replaced. Nothing puts the commands on PATH yet.

- The launcher takes in `lock.rs` and `journal.rs` as files and not the whole library, so it has neither SQLite nor AppKit.
- One start costs about 2 ms more. A new launcher file costs more than 100 ms once, because macOS checks it at its first
  start. So the app writes it only when it has changed.

**On a Mac that has joined another one** it sends the command there and shows the answer as if it had run here. The rules are in
[the agreement between two Macs](mac-agreement.md). On every other Mac all that is new is one look for `mac.json`.

| In `src/bin/launcher/` | What |
|---|---|
| `mac.rs` | What this Mac is to others, and who calls |
| `joined.rs` | One command: from its words to its exit code. Also `millryte call <number>` |
| `words.rs` | Takes the words apart by the fixed list. It decides nothing |
| `files.rs` | Reads the files that the list marks, before anything is sent, and puts the agent's paths back into the outputs |
| `export.rs` | Writes on this Mac the folder that an export has written on the other one, whole or not at all |
| `figures.rs` | Which pictures an agent tool may send. Drafting Desk has the same rule, and both are tested with `tests/figures/cases.json` |
| `far.rs` | One call, sent once, with its files. After a break it asks for the number |

- The words are read by the list that the other Mac sent the last time, in `~/.millryte/mcp/commands.json`, or by that of this app. Only if a command is not in it, or is
  refused there, is the list asked for, and the command tried once more. A refusal means that nothing was done.
- After Ctrl-C it says that the command may go on over there, if it was sent and does not wait for anything.
- If the app hangs after it has taken a call, that looks the same as a command that runs long, and the launcher waits on.
- It takes in `asks.rs`, `list.rs`, `socket.rs` and `speaks.rs` of the library as files, too, so that each rule is written once. By `asks.rs` it refuses a
  call that is too long, leaves out a name that the other Mac would refuse, and looks at the names in an export.
- `tests/far.rs` has both Macs in two folders, and a link between them that breaks where a test wants it to. `tests/across.rs` has two whole apps
  and the real link, and kills an app at each step.

**What the app does for it** is in `src/across/`. `wired.rs` gives it to the link, and on a Mac without `mac.json` it makes no file, no socket and no thread.

| When | What |
|---|---|
| This Mac keeps records, and another one is on its list or connects | It opens `calls.db`, ends what an app before it has left waiting, and answers |
| This Mac has joined another one | It answers its own agents at `calls.sock`, and passes on what they say |
| This Mac is about to join another one | No call runs any more, also none that an app before this one had started and that went on when that one was killed. If one goes on after five seconds, it does not join. Nothing is removed |
| `mac.json` says that this Mac has the records | `sessions.sock` is there, also when no other Mac is approved any more, and goes with the role. It needs `notices.db` |
| The new role is in `mac.json` | The kept answers are removed, now and at each start, until it has worked. The numbers of the calls stay |
| The app ends | No new call is taken. What waits is ended, and the others get five seconds. Their answers go out, for a second at most, and only then the connections are closed. The tools stop at the same time |

**What one approved Mac can make this one hold** is limited in `serve.rs`, also for a Mac that keeps to no agreement: 512 streams, each
with a line of 64 KB, 8 of them with one of 1 MB, 32 MB for calls once they are read, and 64 KB of an answer for each stream. A call is
weighed before anything is made of it, and one that cannot be weighed is refused. An answer is in `calls.db` in pieces of that size, from the
moment it is said, and is never here as a whole: of each output of a command that runs only the last piece is. `tests/memory.rs` measures it.

Files go from the stream straight to the disk, into the folder of their call: 64 MB for a call and 512 MB for a Mac, taken before the first byte
is read. `folder.rs` makes the folder, and deletes it when the tool has ended.

This comes on top. The link holds up to 64 MB for each connection that has arrived and that nobody has read yet (`UNREAD_IN_ALL` in
`src/link/net.rs`), and about 10 MB that is sent and not confirmed yet, which is what `quinn` allows by itself. A Mac has one connection: a
new one closes the one before.

### An agent's connection

`src/bin/launcher/mcp.rs` is what `floor mcp` and `rulebook mcp` start: a process that stays with an agent's session, and
starts the tool in the app anew for each request. On a joined Mac it sends the request to the other one: `ask_there`. See [part 4 of the agreement](tool-agreement.md#the-mcp-process).

What Claude Code did in headless sessions (2.1.357), which decided the design:

| The server | The session |
|---|---|
| Has a new tool and says that its list changed | Can use it from the next message on, not in a turn that is going on |
| Has changed a tool | Goes on with the arguments it knows. An error that names what is needed now is enough for it to correct itself |
| Ends between calls | Starts it again at the next call. If that takes more than 30 seconds, the tool is lost to it |
| Ends in a call | Does not send the call again |
| Has no tools at first | A short `claude -p` run is over before it hears of any |

## The menu

`src/bin/app/layout.rs` says what is in the menu, `menu.rs` shows it, and `icon.rs` draws the icon. The menu and
`millryte status` are both made from one `Status`, so they cannot disagree. The command also gives the reasons.

**The app's icon** in Finder and in its windows is `resources/icon.svg`, the same millstone in colour. `icon-test.svg` is the one
of a test copy. After a change to a drawing, `scripts/draw-icons.sh` makes the `.icns` files, which are in the repository so
that a build needs no other tool.

## Other Macs

In `src/link/`. One Mac can hold the records, and others join it. **A Mac that never joins another and lets none in opens nothing on the
network and writes no file for this**, and `millryte status` says nothing about it. Tests show both.
Its menu has one entry more, "Other Macs", to begin.

| What | How |
|---|---|
| The link | QUIC with the library `quinn`: encrypted with TLS 1.3, and each end proves its Ed25519 key. There are no certificates. It goes straight from Mac to Mac, and no server outside is asked for anything. IPv4, and it lets in only addresses of the home network. A connection stays with the address that it was made from, and a Mac with two addresses in one network answers from the one that was asked (`src/link/asked.rs`) |
| The port | 47341, for UDP. A test copy takes another, from `MILLRYTE_LINK_PORT` |
| When it listens | While the user lets a Mac join, which ends after 10 minutes, and as long as one is approved. At most 64 connections that nobody has approved can be open, and 16 of them from one address |
| Finding the other Mac | By its name on the network, such as `studio.local`, through macOS, which asks only the home network and no DNS server, and at the address where it was last. **The key decides, not the name**: another Mac with the same name is not connected to |
| After sleep | It drops the old connection and connects again at once. Otherwise after 1 second, then 2, 4 and so on, up to 30 |

### Joining

1. On the Mac with the records, the user lets another Mac join. On the other, the user enters its name. **If that Mac is not found or
   does not answer, this one tries again for 2 minutes**, and the menu says why that can be: the first look makes macOS ask the user about
   the local network. Until the answer, macOS can say nothing, or say no already, and it can hold back the search or the connection. After a yes, joining goes on by itself.
2. The joining Mac asks for the other's key over TCP, at the same port. This part is not protected. Another key leads to another number, so step 4 finds it.
3. Both Macs work out six digits from both keys and one random value of each: the numeric comparison of Bluetooth's Secure Simple
   Pairing (Core Specification, Vol 2, Part H, 7.2.1). The joining Mac commits to its value before it sees the other one.
4. **Both users say yes**: one that the numbers are the same, the other to approve. Only then is the Mac on the list.

- **Somebody in the middle has one guess in a million for each attempt, and there are ten.** An attempt counts before this Mac sends
  its value. Otherwise somebody could begin again until the number suits, and hang up before anything is on the screen. At the eleventh,
  the Mac stops letting others join, and says so.
- What the other Mac calls itself is shown in letters only until it is approved, and the joining Mac shows the name that its user typed.
- Whoever was refused cannot ask again until the user lets Macs join anew. At most three can ask at once, each with a number of its
  own, and a click answers the one question that it was made for.
- One that is called like an approved Mac is pointed out. The names are compared as they look on the screen. If both are approved, the
  list shows the first eight characters of the key behind each of the two names.
- **Outside those minutes an unknown key gets nothing**, not even a question on the screen.
- Nothing but the menu can change any of this. The app's socket and `millryte` only show it.
- **An approved Mac may not sign off until the user allows it**, under Other Macs and its name. That asks first, and is for the one entry that was
  clicked: joined again, the Mac has a new one, and may not. It counts once it is saved. "Stop Letting It Sign Off" asks nothing and counts at once.
  If that cannot be saved, the app keeps trying and says so. The right stays over restarts and updates, and goes when the Mac leaves, is removed or joins again.
- **A click that lets a Mac in or takes one away opens a window first**, which keeps the number it was opened for. The rows of an open menu
  change each second, so a click there could be meant for another Mac. If the request is over by the time of the answer, the window says so.
  If the other Mac was approved just before a "no", it says that instead, and where to take it off the list.

- **A join that comes to nothing after the approval leaves no entry on the other Mac.** The joining Mac says so when it closes the connection,
  and the other one waits 120 seconds for that. The joining Mac gives itself 100 until its new role is written: 7 of them for calls of other
  Macs on it to end, and the rest to stop the tools and to count its own records. After that it does not join, and says why.
- **Only that word removes the entry, and only the one of this approval.** After a lost connection the other Mac cannot know what came of it. A
  Mac that joined and was taken off the list would be locked out.
- **So an entry can be left** for a Mac that has not joined: the app was killed between the approval and the new role, or the network was gone
  when it wanted to say so. That Mac goes on with its own records and does not connect. The user can remove the entry, or join again:
  that works as the first time, with a number and both yeses, and the new entry takes the place of the old one, because the key is the same.
- **A Mac that others have joined cannot join one itself.** Its records are the ones that they use.

What the menu shows is in `src/bin/app/macs.rs`, and its texts are in `src/link/words.rs`, which `millryte status` uses, too. For pictures of every
state, without showing anything on the screen:

```
MILLRYTE_PICTURES=<folder> cargo test --bin millryte-app -- --ignored pictures
```

### Removing

The Mac goes off the list, and its open connection ends, in one step. If the list cannot be written, it is cut off all the same. The app then
keeps trying to write it, and says that the Mac would be back after a restart until that is done.

The removed Mac hears it, also later when it comes back. **But if it was the only one and away at that moment, it cannot hear it**, because
nothing listens any more. So "Cannot reach" names both reasons, and the user can join again from there.

### Changing the role

**A tool learns from its start line which Mac it is on.** The app reads `mac.json` anew just before each start, and keeps no id from earlier. If
the file is wrong, or its id does not belong to this Mac's key, no tool starts, and the menu says why. An error that can pass, such as too many
open files, is tried again like any start that failed. In normal mode the start line says nothing about it.

`role::change` in `src/role.rs` holds everything still while the file is written:

| Step | What is on the disk | If the app is killed here |
|---|---|---|
| Commands wait, and `swaps` goes up | The journal says `holding`, without the id of an update | The next start clears the journal. `mac.json` is as before |
| All four tools stop, and the lock is held alone | The same | The same |
| `mac.json` is written | The new one | The next start clears the journal, and the tools start with the new one |
| The tools are let go. Then the journal is cleared, and commands go on | Nothing is left | Nothing to do |

- **An update and a change of the role never happen at once.** Whichever is first in the journal goes on, and the other one is refused. An update that is only being tried counts.
- **The tools are let go before the journal is clear**, here and when an update is called off. After it, whoever comes next can hold them, and would lose them again.
- Whoever has to try again to clear the journal clears only what it has begun itself.
- If a tool does not stop in 15 seconds, or a command runs for 30 seconds more, nothing is changed and the menu says why.
- The link goes on meanwhile. Until the file is written, both users can still say no.

**The first Mac that is approved** is such a change, because `mac.json` begins to be there with it. The next ones are only added to the list,
and no tool stops. **A list that was copied from another Mac** gets its new id before the first tool starts. If that fails, as on a full
disk, no tool starts: a row with another Mac's id would keep it for ever.

`take_role` in `src/link/mod.rs` changes the role for joining and for leaving. It runs inside the same hold (`role::held`), and this Mac's own records
are moved in it: see "Old records".

**"Removed" comes only from the other Mac's own word**, on a connection where its key was checked, and only a Mac that knows its list says it.
After quitting, a crash, a lost connection or an unknown reason, the joined Mac stays joined and tries again.

**While something is saved, the state of the link stays locked**, so that checking and writing are one step. What the menu shows does not wait
for that: it is what was so when saving began. A click waits, and so does another Mac that connects at that moment. On a very busy disk
that can be seconds. A call of another Mac is written down without that lock, so only removing a Mac waits for it.

### Old records

A Mac that joins another one uses the records there. **Its own are set aside, untouched, and come back when it leaves.** No tool runs on it
meanwhile: the menu says "Uses the records on Studio", and at a tool's port Millryte itself shows the pages of that Mac (`src/across/front.rs`).

They are in `~/.millryte/old-records/<time>/`, a folder for each tool, with everything that was in it. `about.json` beside them has how many rows
each table had, and the size and checksum of each store. `mac.json` names the folder.

| Step of joining | If the app is killed here |
|---|---|
| All is held still, no program has a store open, and each store is counted. An empty small folder is made for each tool | This Mac has not joined. The next start clears up |
| **`mac.json` says `joined`, and names the folder** | The next start does the rest |
| Each tool's folder is exchanged with the small one, in one step of the disk | The next start does the rest |
| `about.json` says that it is finished | Nothing to do |

Leaving goes the other way round: the folders come back first, and then `mac.json` says `records`. **A stop in between means that this Mac is
still joined**, so the next start sets aside again what had come back, and the user can leave once more. If leaving stops halfway without a
stop of the app, the menu says so, and the app sets the rest aside again at once.

Before this Mac leaves, the question says from which day its own records are, by this Mac's clock. It names no day if
`about.json` does not say, if that day cannot be, if the records changed after they were counted, or if not all are set aside.

**If Millryte has changed since the records were set aside, it backs them up before the first folder comes back**, because each tool may
bring its store up to date at its next start. `about.json` says which version set them aside. If it does not say, they are backed up, too.

- The backup is `~/.millryte/backups/<time>-before-leaving-<name of the folder>`, with a file for each tool that has a store. It is made from
  clones, so the records stay as they are, byte for byte.
- **Without a backup, this Mac does not leave.** Nothing has been moved then, and the text says why and what to do: make room on the disk, or
  replace the folder of a tool whose store is damaged. The whole folder, because a `-wal` file that stays beside another store spoils it.
- Leaving again, after a stop or an error, replaces the backup of the same folder.
- `<tool>.not-started` beside a copy means that the tool has not run with these records yet. It goes when the tool is healthy for the first
  time, but not while a new version is being checked, which can still be taken back. Until then the backup is not deleted, and if the tool does not start, the menu and `millryte status` say where it is.

To put a backup back, choose Stop in the menu if the tool still runs, and then:
`rm -f <the store>-wal <the store>-shm <the store>-journal`, `cp <the backup> <the store>`. Do this only once a version of Millryte is
installed that can bring the store up to date, or the tool fails in the same way. Then start the tool from the menu.

- **What stays in the old place can only be read**, and has a note that says where the records are. So a tool that is started by hand makes no
  new store there.
- **Before joining, this is refused and named:** a store that is damaged, one that a program has open, one in a place that a variable names
  (also one that only the login shell sets), and one on another disk.
- **After joining, nothing is refused.** If a program has a store open at the next start, this Mac stays joined and works. The menu names the
  program, and the app tries again every 30 seconds. It ends no program.
- **If a store was changed between counting and moving**, it is kept as it is, and the menu and `about.json` say so.
- New records in the old place are never moved or deleted. Leaving is refused, and names them.
- **An update on a joined Mac touches no store** and makes no copy of one. A store that was set aside is brought up to date by its tool, at the
  first start after leaving, and is backed up before that.
- **A tool starts on what `mac.json` says at that moment**, read once for the role and the id. If it cannot be read, no tool starts.
- **If `mac.json` is lost while this Mac is joined**, the next start takes it for a Mac that never joined one. Then no tool starts whose place
  still has the small folder, and the menu says where its records are. To use them, for example for the Floor:
  `chmod u+w <the small folder>`, `rm -r <the small folder>`, and `mv <the records> <the place of the small folder>`.
  For a tool that had no records, the first two are enough. The Finder may refuse, because the small folder can only be read.
  **Not if the menu says that the records have moved to another Mac**, or that Millryte cannot tell. Those here are then old, or may be. With
  them in their place, two Macs would have records.
- `~/.millryte/calls.db` stays where it is. It is about this Mac, not about its records.
- The folder is deleted when this Mac has left and nothing but the small folders is in it. One with records in it is never deleted.

**When records move to another Mac**, the last line of `moves.json` says who has them, and `mac.json` follows. `src/link/moves.rs` reads it. Nothing
starts a move yet. This is what the app does already when it finds such a file:

| What it finds | What it does |
|---|---|
| The two files do not fit together, or `moves.json` cannot be read | No tool starts, no page opens and there is no link. The menu says why. **Commands and agents look only at `mac.json`, so they can go on** |
| A move that is not over | Joining, leaving and approving another Mac are refused, and so is an update. Calls are refused with `moving`. Nothing is set aside, and no answer is removed |
| The records have moved away | "Leave" is refused, because the records that are still here are old. The mark in `about.json` says the same, also after a new key |
| A joined Mac has lost its key in the middle of a move | Joining again, leaving and setting aside are refused: its folders can be half moved |

- **An update is made also where the two files do not fit together**, because the newer version may know more. It tries, backs up and puts back
  no store then.
- **A key that cannot be read is not a missing one.** With a missing one, or one of another Mac, the old lines give this Mac nothing. With one
  that cannot be read nothing is given out, and nothing is changed.

`src/own.rs` has the order of the steps, and `src/old_records.rs` moves the folders.

### What is kept

All in `~/.millryte`, for this user only (0600):

| File | What |
|---|---|
| `mac.json` | The role of this Mac, its id and name, the approved Macs, or the one it has joined. An id is always 64 lower-case hexadecimal digits. The name follows the one in System Settings, at each start and each time a Mac may join. It is first written when a Mac is approved or this one joins another, and never deleted. One that cannot be read means that nothing listens and nothing connects |
| `mac.key` | This Mac's key, with the id of its hardware |
| `moves.json` | Each step of a move of the records from or to this Mac. There is none on a Mac whose records have never moved. No version writes it yet |
| `notices.db` | Which notices this Mac's Allele was given, so that none is typed twice, and which sessions it has named |

**If the menu says that Millryte cannot use its file `notices.db`**, also after it has worked for a while, look at the reason in `app.log`. A full disk, missing rights and a file of a
newer version go away without it, and then it works again by itself. Only if the reason is that the file is malformed or not a database: quit
Millryte, move `notices.db`, `notices.db-wal` and `notices.db-shm` into another folder, keep them, and open Millryte again. **The price:** a
notice whose answer was lost just before can be typed a second time, and a session whose workspace is closed at that moment counts as ended
until Allele names it again. Millryte never does this by itself.

If the hardware is another, such as after moving to a new Mac, the key is not used: the new Mac gets its own, and approves nobody. **This is
against a copy made by accident. It does not stop an attacker** who can read the files of this user: they can change the id as well.
The key is not in the keychain: a program that can read these files can already change the tools' data and the list itself, so it
would add little, and macOS asks questions about it when an app is signed in another way.

## Opening a tool signed in

A click on a running tool asks it for a one-time link, and the app opens that through macOS. `src/links.rs` is the app's half
of [part 7 of the agreement](tool-agreement.md#7-the-sign-in-link).

- **Only the menu can ask.** The `millryte` command and the app's socket have no way to, and no log, status or error holds a
  link.
- **On a joined Mac** the click goes to the Mac with the records, whose tool makes the link, and only what stands after its `#` comes back:
  [part 1 of the agreement between two Macs](mac-agreement.md#1-a-call-and-its-answer). A note about a click ends when this Mac leaves or joins another one.
- **One page for each click.** A second click takes the place of the first, and a second link for one click is ignored.
- **No link within 10 seconds:** the plain page is opened, and the menu says "Opened without signing in. Click again to retry"
  under the tool until a link works.
- **The app checks its own bundle first** (`src/seal.rs`), before it starts a tool or macOS registers it, and at every start.
  The bundle has to be signed by us, by the same requirement that the tools have for the app. If it is not, or any file was
  changed after signing, the app ends and says so ([below](#when-it-does-not-start)).
- **So a bundle made without the company's certificate does not run.** Use `headless` instead, as described below.

The app never changes a page that is already open. The browser decides which tab a link opens in.

## When it does not start

It says so once, in one message, and the details are in `app.log`. The rule is in `src/refuse.rs`, the words in `src/bin/app/ask.rs`.

| Why | The message | Then |
|---|---|---|
| The app was changed, or its table cannot be read | Millryte cannot start. | It ends with 0, so macOS leaves it alone until the next login, or until somebody opens it |
| Somebody else signed it | This copy of Millryte is not from Deverge. | The same |
| It is switched off in System Settings | Millryte is turned off. | System Settings is open at that place |
| macOS did not start it | macOS did not start Millryte. | Open it again |
| Anything else, such as a folder that cannot be written | Millryte could not start. | It ends with 1, and macOS starts it again. The message comes back only after a proper start, a restart of the Mac, or some days |

- **Nothing in it is from the bundle** if that is not as it was signed: the words are fixed, and the icon is one of macOS's own.
- **Nothing is said while the helper of an update runs.** It puts the old version back, and has a message of its own if that does
  not work. After a login it may take 30 seconds until it is there, and so long the app waits before it says anything. A job without a
  process does not count. If the helper goes, the app says it at its next start.
- **If it is put right while the message is open,** the new one starts when the message is closed.
- **It looks at the signature twice**, some seconds apart, because an app that is just being copied is not whole yet.
- **At a terminal** there is no window, only the text. A test copy writes its messages to `logs/not-started.log` in its folder.

## Custom hosts

A tool's page always works at its own address, such as `http://floor.localhost:4777`. **The user can give each tool one more name**:
Settings… in the menu, or `~/.millryte/settings.json`. The rules are in `src/hosts.rs`, the window in `src/bin/app/settings.rs`.

```json
{ "hosts": { "floor": "floor.example.test" } }
```

- **The app passes the name to the tool, and that is all.** The tool then also accepts it (`hostname` in the [agreement](tool-agreement.md#the-start-line)),
  and Open uses `https://<name>`. The app doesn't look whether the name leads anywhere. It never turns one off, and it warns about
  nothing. How the name reaches the Mac is the user's own business: [one way to set it up](custom-hosts.md).
- **Always `https`, without a port.** So an entry in the hosts file is not enough: something has to answer at port 443 with a certificate.
- **Save starts the changed tools again at once**, also while somebody uses their page. The others are left alone.
- **"Restart All Tools" reads the file again**, for a name that was written into it by hand. It waits for nobody either.
  Settings reads the file each time it opens. If you write into the file while the window is open, Save writes over it.
- **What was typed on an open page and not sent stays there**, in all four tools. A restart ends the sign-in, so sign in again with Open
  before you send it. A page at a name that the tool no longer has keeps the text too, but cannot send it: copy it to the new address.
- **A wrong name in the file turns off only itself.** Settings shows it in its field, with the reason, and the log has it too. If the file
  cannot be read at all, no tool gets a name, and Settings says why. The file stays as it is until somebody saves.
- **A name that is refused** is said below its field, and nothing can be saved: anything that is not a host name, the same name twice,
  the four tools' own names such as `floor.localhost`, and names that end in `.test-copy.localhost`. Those are for test copies, which
  take no others. So a test copy of Millryte never has the name of a real tool.
- **`millryte` cannot change a name.** Any program can use that command, and a sign-in link goes to this name. A program that can write
  to the user's files could change `settings.json`, though. The app does not protect against that, as part 7 of the agreement says.

## Test copies

Only the table that ships, in a bundle, makes the real app. With any other identifier, folder, port, program or setting, or
with the stand-in in a tool's place, it is a test copy. The menu then begins with "TEST COPY, not your real tools", as does
`millryte status`, the menu bar has "TEST" beside the icon, and the app's own icon has a red band with "TEST". The app works this out itself; there is nothing to set.

## Trying a tool against the app

Write a table with ports and a folder of your own, and never those in `resources/millryte.json`:

```json
{ "identifier": "test", "home": "/tmp/my-test", "tools": [
  { "name": "floor", "title": "Floor", "port": 24777, "program": "/full/path/to/floor",
    "env": { "FLOOR_DB": "/tmp/my-test/floor.db" } } ] }
```

```
cargo run --bin headless -- table.json
MILLRYTE_SAFE_MODE=1 MILLRYTE_HOME=/tmp/my-test cargo run --bin millryte -- status
```

**Do not sign in to it.** The address has the real tool's name, and a browser does not keep cookies apart by port, so
signing in would overwrite the real tool's sign-in. A copy with a name of its own runs in safe mode, which the app does not
do.

Name a throwaway store, as above: the app does not run a tool in safe mode, so without it the tool opens the real one.
To see a tool that already behaves, use `target/debug/stand-in` as the program. The words that make it misbehave are at the
top of `src/bin/stand-in.rs`.

## Checks

```
cargo fmt --check && cargo clippy --all-targets && scripts/test.sh
scripts/check-bundle.sh <folder with the four tools>
scripts/check-release.sh
scripts/check-waits.sh
cargo test --test links -- --ignored --test-threads 4
cargo test --test full -- --ignored
cargo test --test far a_full_disk -- --ignored
DRAFTING_DESK=<a build of it> cargo test --test far a_real_drafting_desk -- --ignored
scripts/check-launchd.sh
```

**`scripts/test.sh` runs the same tests as `cargo test`, several files side by side.** Their folders are on a disk in memory, because an
update forces each step onto the disk, and a Mac does only a few hundred of those in a second. GitHub tests on a real disk.
The tests and the check scripts put their temporary folders where `TMPDIR` says, and remove them at the end. What tests share stays in
Cargo's `target`, and so does what they said in the last run of `scripts/test.sh`, in `target/test-logs`: one run at a time in a checkout.
A test program that ends before its tests are over, or runs none, fails the run, also if it ends with 0: `scripts/has-run.sh` looks at what each
one said, here and on GitHub.
`scripts/show-update.sh` has its folder in the home folder until `end`, because macOS lets no app in `/tmp` send a notification.
A real launchd job has a folder of its own, `~/millryte-test-job-file.<name>`, with all that it reads and writes, about 13 MB for
`--test links`. It is not in `TMPDIR`, because launchd gives a job no access to an external drive, and a program that asks for it brings up a
question on the screen. That is for `--test links`, `--test jobs` and `scripts/show-message.sh`. `scripts/job-folder.sh` removes it at the
end, also when the test is killed, and the next run removes what is still left of a test that no longer runs.
A disk for a test is mounted only by `scripts/mount-disk.sh`, with the user's own rights. macOS's disk service would ask for the
administrator's password if the folder is on such a drive, and wait for ever. If macOS refuses, the run stops and says so. `tests/disks.rs`
looks for scripts and tests that mount in another way.
`TMPDIR` must be short, because macOS allows 103 bytes for the path of a socket. If it is too long, the tests that need one say so.

**On GitHub, the same tests are divided over three Macs** by `scripts/test-part.sh`, because most of their time is waiting. In each part one
file runs after the other. A new file or test is in the part "rest" by itself. If that part gets too slow, name the file in another one, at
the top of the script. A name that is gone stops the run. A test program that takes more than ten minutes is ended, and the log names the
tests that had not ended by then. One that runs no test fails, unless the script names it as one that has none. A
fourth Mac checks the release scripts, and the lint runs on Linux. All our repositories share the few Macs that GitHub gives us, so a fifth
would mostly wait. There is no cache: it would save about ten seconds in a build of 40.
If a program ends without a result, the script names the signal or the exit code and the tests without an answer. On GitHub it also shows what
macOS wrote about the crash (`scripts/crash.pl`): the reason and the functions, never the whole report, which names the computer. On your own Mac
only with `CRASH_REPORT=1`.

While you work, `scripts/test.sh --changed` runs only what your changes can affect, and says what it left out.

What keeps the tests quick, and has to stay so in new ones:

- A test takes its processes from `tests/budget` before it starts them. No more than 40 run at once, whichever files run together.
- macOS checks each new program file at its first start, which takes half a second or more, one after the other. So test apps are signed once, and
  each test gets links to them. Never write into a program in a test app: replace the file.
- Cases of one test run side by side with `each`.

`check-release.sh` needs Node and pnpm. `check-release.sh tools` and `check-release.sh app` are its two halves, which GitHub runs at once. With `SIGN_ID=<fingerprint of the certificate>` it also checks the packing.
The one with `--test links` has macOS run the app's link code under different signatures, with nothing on the screen. The last one signs a
test app with an identifier of its own, has macOS run it, kills it, quits it, opens it again, changes it and removes it.
Both need a "Developer ID Application" certificate, so they do not run in CI. With one,
`MILLRYTE_TEST_SIGN="Developer ID Application" cargo test --test program` runs whole updates that ask for the real signature. `scripts/bundle-mac.sh` makes the
bundle; the real identifier has to be asked for with `--real`, because opening that bundle adds it to your login items.

## Which changes wait

`.github/waits.txt` lists the files whose changes wait for the maintainer's yes, however small they are: signing in, the updater, signing,
releases, libraries and what else touches security. Which files changed decides it, not the reviewer. **Anything new waits as well,
whatever file it is in**, and that no program can see.

`scripts/waits.pl` says it for your branch, and GitHub says it on each pull request. It only says so: it stops nothing. A new version
of a tool in `resources/tools.json` waits if a file on that tool's own list changed, and always if the tool has no list or its changes
cannot be seen.

A pull request could change the check itself, and the list on main can have more lines than when the branch began. So whoever merges
runs the check that is on main. It reads the list there as well:

```
git fetch origin
git show origin/main:scripts/waits.pl | perl - "$(git merge-base origin/main <commit>)" <commit>
```

## Making a release

`resources/tools.json` names the version and the commit of each tool, and the Node and pnpm that build its dashboard. Rust is the
one in `rust-toolchain.toml`, for all of them. **The four on the list have to be tested together before a release.** See "The real tools in an update" below.

| Step | What it does |
|---|---|
| 1. The last commit before the release raises `version` in `Cargo.toml` | Only that commit can be packed, so a version is always one commit. A fix after it needs a new number |
| 2. `SIGN_ID=<fingerprint> scripts/bundle-mac.sh --release <folder>` | Builds the tools and Millryte from fresh copies of their commits, and puts the signed app into the folder |
| 3. `scripts/notarize.sh <Millryte.app> <name of the stored sign-in>` | Uploads the app to Apple, and puts Apple's answer into it. A person does this |
| 4. `scripts/pack-release.sh <Millryte.app> <folder>` | Makes the zip, its `.sha256`, and a `.built-from.json` that says what is in it. Uploads nothing |
| 5. `scripts/publish-release.sh <tag>` | Checks the files on the draft once more and shows them to everybody. Only after the maintainer's yes |

`security find-identity -v -p codesigning` shows the fingerprint. A name is not enough, because two certificates can have the same.

Each step stops instead of guessing:

- **A tool's commit** has to be on the main branch of its repository, so a proposal that nobody has agreed to cannot get in.
  Millryte's own has to be on main at GitHub when it is packed, whatever `origin` is.
- **No program is taken from outside.** A tool can also be built without its dashboard and say nothing, so every file of the
  dashboard is looked for in the finished program.
- **Nothing of the Mac gets in:** no variables, no settings of cargo, git or npm. Only the npm packages that a tool allows run a
  script when they are installed. At the end the app is searched for the user's name and home folder.
- **Versions are never installed** by these scripts. If Rust, Node or pnpm is missing in the version that is listed, they say which.
- **The packed file goes through the updater's own check**, the one that a user's Millryte makes.

### What may be given to everybody

**A version for everybody has only commits that everybody can read**, on the main branch of the tool's repository at GitHub. Nobody keeps
a list: making a repository public is the decision. A missing licence keeps a version private, too.

`not_public` in `scripts/release-lib.sh` asks GitHub as somebody without an account, and without any setting or sign-in of the Mac it runs
on. No answer counts as no. It is asked each time:

| Where | If one tool cannot be read by everybody |
|---|---|
| The job "the tag" on GitHub | It stops, and nothing is built |
| The job "pack" on GitHub | The files get "private" names |
| `scripts/pack-release.sh` | It stops. With `PRIVATE=1` it packs, under "private" names |
| `scripts/publish-release.sh` | It stops, and there is no way around it |

**Never use the button "Publish release" on GitHub.** It checks nothing, and GitHub cannot take it away from an admin. So every draft is called
"PRIVATE, do not publish" until `scripts/publish-release.sh` gives it its name. That script also has GitHub write the text anew, and stops if
a newer version is out, because every app would be offered the older one. Delete the draft of a private version once it is installed
and its files are kept somewhere else.

**What this cannot see:** something in a public repository that should not be there.

**GitHub builds only from tools that everybody can read**, and has no token for others. `scripts/publish-release.sh` publishes nothing if
`release.yml` names one again. A version with a tool that is still private can only be built on our own Macs.

### On GitHub

A tag does steps 2 to 4 of the table under "Making a release" on GitHub, and saves the files as a **draft** release. Nothing there
publishes it: a person does that, with step 5 of that table.

1. The commit that raises `version` is merged to main.
2. **Wait until the checks on main have passed for that commit.** With it checked out, `scripts/on-github.sh passed` says nothing then, and
   otherwise what is missing. A tag is public at once and is never moved, so if the commit turns out to be at fault, its number is lost.
3. `git tag v<version> <commit>` and `git push origin v<version>`. The draft is not public.
4. The draft is under "Releases", only for those who can write to this repository. Files that are only for our own Macs say
   "private".
5. **Publish it only if every job of the run is green**, with `scripts/publish-release.sh v<version>`. It also looks whether files are
   missing, or one that is no release is still there.

| Job | What it does | What it can use |
|---|---|---|
| the tag | Stops unless the tag is the version of its commit, set by that commit, which is on main, the checks have passed for it, and everybody can read the commit of each tool | the list of runs, only to read |
| build | Builds the app without the certificate | nothing |
| sign | Signs it and has Apple check it. Builds nothing, and starts nothing out of the app | the certificate and Apple's key |
| pack | Packs it, and asks the app itself whether it would take the update | nothing |
| remove what went between the jobs | Takes the two files off the draft that brought the app from job to job, also if something failed | nothing |

**No release without passed checks.** Every run of `ci.yml` for exactly this commit must have passed, and there must be one. The runs of its
pull request do not count: they tested it together with the main branch of that time. `scripts/publish-release.sh` asks the same.

| What it says | What to do |
|---|---|
| The checks never ran | `gh workflow run CI -R devergehq/millryte --ref main` while the commit is the newest of main, and later `--ref v<version>` |
| One still runs | Wait. Then run all jobs of the release again |
| One failed | Find out why. If the commit is not at fault, run that one again: `gh run rerun <id> --failed`. A new run does not count for it. GitHub allows this for 30 days; after that, make a new version |

**What the separate jobs do not do.** They keep the certificate away from code that comes from packages. Such code runs in "build", and
as part of the app in "pack". Both jobs can write to this repository's releases, because only that shows them the draft. So it could change
a release while the job runs. It cannot change main, and no Millryte takes an update that Deverge has not signed.

**Everybody can read the log.** So it only names the tool that could not be built. Why is said on a Mac, with the same commit checked out:
`SIGN_ID=- scripts/bundle-mac.sh --release <folder>`. If a job fails, run all jobs again, not only that one.

**To set up once, by the maintainer:**

1. An environment for signing, which only a tag `v*` can use. As an ordinary secret, a workflow on any branch could use them:

   ```
   gh api -X PUT repos/devergehq/millryte/environments/release --input - <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
   gh api -X POST repos/devergehq/millryte/environments/release/deployment-branch-policies -f name='v*' -f type=tag
   ```

2. A rule for tags, because GitHub runs the workflow of the commit that has the tag, and that one could leave out the check for main.
   Settings, Rules, Rulesets, "New tag ruleset": active, for `v*`, with "Restrict creations", "Restrict updates" and
   "Restrict deletions", and "Repository admin" on the bypass list. It keeps out everybody who is not an admin, and no program that
   works with an admin's account.
3. The secrets, with the names that Allele has. Without a pipe, `gh` asks for the value:

   ```
   /usr/bin/base64 -i DeveloperID.p12 | gh secret set MACOS_CERT_P12 -R devergehq/millryte --env release
   gh secret set MACOS_CERT_PASSWORD -R devergehq/millryte --env release
   /usr/bin/base64 -i AuthKey_XXXX.p8 | gh secret set ASC_KEY_P8 -R devergehq/millryte --env release
   gh secret set ASC_KEY_ID -R devergehq/millryte --env release
   gh secret set ASC_ISSUER_ID -R devergehq/millryte --env release
   ```

   The key is a team key of App Store Connect, not one of a person: `notarytool` is called with an issuer, which only a team key has.
   Give it the role "Developer". Apple's manual names no smallest role; others report that this one is enough. The first tag shows it.
   Afterwards, delete both files or keep them in the password manager. They should not stay in a folder.

### The licences of what is inside

The build collects them itself, nobody keeps a list by hand. "Licences" in the menu opens the page. It has the four tools, every
library in the finished programs and dashboards, and their texts.

| What | Where the list comes from |
|---|---|
| Libraries in Rust | `cargo tree` for each program, without those that only help to build it |
| npm packages in a dashboard | `scripts/pages-of.mjs` notes them while the pages are made. The lock file lists several hundred more that never get in |
| Packages that others have packed into their own files | The source maps of those files name them. Their texts are in `resources/packed/`, one folder for each version |
| Rust itself, and SQLite | Rust's own page, which comes with each version, and a sentence |

**What this cannot see:**

- a package that has others packed into it and comes without a source map
- code that somebody copied by hand and does not mention
- a library that was copied into a tool's repository, has the tool's own licence and brings no text of its own: it looks like a part
  of the tool

A file counts as the text of a licence only if it has the words of that licence. `scripts/notices.pl` knows the licences that fit an app under Apache 2.0. **It has to say no to everything else until the maintainer has
decided on it**: a licence that is not on its list, a text that is missing, a tool without a licence, a dashboard whose packages
nobody knows, or a packed one that is not in `resources/packed/`. A new version of mermaid can bring such a one: take the text from
that package at npm. Such an app is still built, for our own Macs. It says that it may not be given to others, and why: at the end of the
build, on the page and in `built-from.json`. `scripts/pack-release.sh` then refuses it. With `PRIVATE=1` it packs it under names
with "private" in them, which no Millryte takes for an update.

"Repeatable" means the same commits, libraries, compilers and settings. It does not mean the same bytes: a signature has the time in
it, and a dashboard has a random number in the names of some files. `NOT_NOTARIZED=1 scripts/pack-release.sh` is for trying it
without Apple. The files then say so in their names.

## The real tools in an update

At each release, and when `resources/tools.json` changes. The other tests have a stand-in in every tool's place; this one has the
four programs of the release. It needs no certificate, and never opens a store of yours:

```
SIGN_ID=- scripts/bundle-mac.sh --release <folder>
scripts/real-tools.sh <folder>/Millryte.app <new folder>
MILLRYTE_TEST_REAL=<new folder> cargo test --no-fail-fast --lib --test program --test mcp --test hosts -- --ignored --nocapture real_tools
```

The part in `--test hosts` gives each of the four a custom host. Both addresses then have to work, and no other.

The part in `--test mcp` compares what the MCP servers of the four offer with `resources/agent-tools.txt`: each tool, and each
argument, also inside others, and the values of one that takes only certain ones. If it finds a new one, the maintainer decides whether agents get it, and only then it goes on the list.

The part in `--lib` compares the commands of the four, by their `--help`, with `resources/mac-commands.txt`. A new command or argument
fails it until it is on that list, or left off by name in the test. So does an argument whose value `--help` calls a path, such as `<PATH>` or `<BODY_FILE>`, until it has a mark for files. **It does not see what a tool
hides from its `--help`.** Such a command is refused, because it is not on the list. The part also compares what the agent tools say of their arguments with the check: an object, a list or a plain value. And it gives each tool a `MILLRYTE_CALLER` that cannot be read, which the
tool has to refuse. **The list must not be given out with a tool
that does not.**

All four go to a newer version whose stores have a higher number, once to stay there, and once to be taken back because another
tool crashes. Meanwhile an agent writes to all four through the launcher. The stores are made up, and hold confirmed designs, an
approved review, a comment and an active rule. Afterwards every row from before has to be there unchanged, with who confirmed what
and when, and every note of the agent exactly once. The versions of the release then have to read and write their stores again.

**The newer versions are throwaway builds.** `scripts/real-tools.sh` makes them from the commits on the list, and gives each a real,
tiny step: a store number that is one higher, and one new table. Raising only the number is not enough. A tool may then make all its
tables again and fail at the first one, as the rulebook did. When a tool has changed so much that its step no longer fits, the script
stops and names it. Then correct the step in the script.

**It does not show** that a tool's own next step keeps its data. When a tool raises its store number, put that version into `new/`.

## At each release, from the second one on

The launcher of one release has to work with the app of the next, and the other way round. Run the test of each with the
launcher of the other. It takes several minutes, because a released launcher waits a full minute:

```
LAUNCHER=<previous Millryte.app>/Contents/Helpers/launcher cargo test --test launcher --test mcp
git worktree add ../previous <previous tag>
LAUNCHER=<new Millryte.app>/Contents/Helpers/launcher cargo test --manifest-path ../previous/Cargo.toml --test launcher --test mcp
```

The tests in `together::` are about `millryte mcp`, which a launcher up to 0.13.0 does not know. With such a launcher, add
`-- --skip together::`.

## Using the tools of another Mac

[mac-agreement.md](mac-agreement.md) describes how it works. What passes calls on and answers them is in `src/across/`, and the
link carries it. The Mac with the records gives out the tools' pages to read (`pages.rs`) and makes changes on them (`change.rs`), and a joined Mac shows them at the usual addresses (`front.rs`). A click in its menu opens them signed in (`sign_in.rs`). Notices and the states of sessions go through `sessions.rs`, `allele.rs` and `notices.rs`: `waker.rs` has `sessions.sock` there while this Mac has the records, and a test copy asks a stand-in for Allele in its own folder.

This was tried between two Macs, and has been in real use since 0.19.0 (30 December 2026). What real use has not shown yet is a long sleep of the joined Mac.

## Not built yet

Putting the commands on PATH.

Moving the records to another Mac. The steps are there (`src/link/steps.rs`), but nothing in the app begins them.
