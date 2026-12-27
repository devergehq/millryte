# The agreement between two Macs

How a Mac without records of its own uses the tools of another Mac, and what the two Millrytes and the four tools say to each
other for that. It adds to [the agreement between the app and its tools](tool-agreement.md), which stays as it is.
This is version **1** of the link.

- **The Mac with the records** has the four stores. **A joined Mac** has none in use, and passes every call on.
- *Must* means a test fails without it. The design says why; `D-` and `R-` numbers point there.
- **Nothing of this is built yet.** It is the text that the app and the tools are built from.
- A Mac that never joined another one is in **normal mode**. For it, [nothing changes](#10-normal-mode).

| Part | The answer in one line |
|---|---|
| [1. A call and its answer](#1-a-call-and-its-answer) | One stream for each call: a line of JSON, then the files. The answer has the same form |
| [2. Who made it](#2-who-made-it) | One JSON object, `MILLRYTE_CALLER`, made on the Mac with the records. It can only take rights away |
| [3. The one check](#3-the-one-check) | One function on the Mac with the records, before any tool starts and before any page request |
| [4. Versions](#4-versions) | A number and the oldest one still spoken. If they don't fit, the message names the Mac to update |
| [5. Call numbers](#5-call-numbers) | Noted before the call runs, kept with its result. Nothing is ever sent twice |
| [6. Files](#6-files) | Contents travel, paths don't |
| [7. The fixed lists](#7-the-fixed-lists) | Every command, agent tool and page change that may come from a joined Mac |
| [8. Commands that wait](#8-commands-that-wait) | Ordinary calls that survive a short break and end when nobody listens any more |
| [9. Notices and session states](#9-notices-and-session-states) | The tools ask Millryte, and Millryte asks the Mac where the session runs |
| [10. Normal mode](#10-normal-mode) | No file, no variable, no difference |

```mermaid
sequenceDiagram
  participant A as Agent
  participant J as Millryte on the joined Mac
  participant H as Millryte on the Mac with the records
  participant T as The tool
  A->>J: floor say "..."
  J->>H: call line, with a new number, then any files
  H->>H: The one check, and note the number
  H->>H: Take the update lock, and note that it starts
  H->>T: Start it, with MILLRYTE_CALLER
  T->>H: Output and exit code
  H->>H: Keep the result under the number
  H->>J: answer line, then the output and any files
  J->>A: The same output and exit code
```

## What each Mac knows about itself

`~/.millryte/mac.json` says which role a Mac has. The part of Millryte that joins Macs writes it, whole and with mode 0600.
The launcher and the app read it.

```json
{"format":1,"role":"joined","id":"3b6a…64 characters…","name":"Laptop","records":{"id":"c01d…64 characters…","name":"Studio"},"macs":[]}
```

| What is there | What it means |
|---|---|
| No file | Normal mode |
| `"role":"records"` | The Mac with the records. `macs` holds the approved ones: `{"id","name","sign_off"}` |
| `"role":"joined"` | Every call goes to the Mac in `records` |
| It cannot be read, `format` or `role` is unknown, or `joined` without `records` | **Every command refuses with 78.** It is never taken for normal mode |

Fields that a reader does not know are ignored. `id` is a Mac's public key, 64 lower-case hexadecimal characters. Compare `id` only: a
name can change, and two Macs can have the same one.

**On a joined Mac no command opens a store**, also not when the link is down (R-15). One exception is for tests: with
`MILLRYTE_SAFE_MODE=1` a command runs on this Mac, as in [part 5](tool-agreement.md#5-safe-mode) of the other agreement, where it needs a
store variable that names a copy. A store variable without safe mode is refused with 78, because a joined Mac's own old
records would be the likeliest thing it names.

## 1. A call and its answer

Two Macs keep one encrypted connection. How they join and connect is not part of this text. **Every exchange has a two-way
stream of its own**, so a slow one holds up no other. Whoever opens the stream sends one line of JSON, then the bytes that this line
announces, then closes its direction. The answer has the same form.

The first stream after connecting says [hello](#4-versions). After that, the kind of an exchange is the only field at the top of its line:

| Line | Who opens it | What it is |
|---|---|---|
| `{"call":{...}}` | Joined Mac | Something to run: a command, an agent tool or a change on a page. Always with a number |
| `{"ask":{...}}` | Joined Mac | What became of a number ([part 5](#5-call-numbers)) |
| `{"stop":{...}}` | Joined Mac | Nobody waits for this call any more ([part 8](#8-commands-that-wait)) |
| `{"list":{}}` | Joined Mac | The [fixed lists](#7-the-fixed-lists) and the agent tools with their descriptions |
| `{"page":{...}}` | Joined Mac | A page or a part of one, to read. No number |
| `{"sign_in":{"tool":"floor"}}` | Joined Mac | A sign-in link, for a click in its menu |
| `{"sessions":{...}}` | Mac with the records | A question or a notice to the other Mac's Allele ([part 9](#9-notices-and-session-states)) |

An unknown kind is answered with `{"refused":{"code":"unknown_kind","text":"…"}}`. A line is at most 1 MB, and everything announced
after one at most 64 MB together. More than that is refused, in both directions.

### The call

```json
{"call":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","kind":"command","tool":"review-desk","command":"evidence put","args":[["--review","7"],["--file",{"file":0}],["--dir",{"files":[1]}]],"stdin":null,"from":{"project":"bakery","workspace":"9f2c1a7b","session":"5f0e1d2c-0000-4000-8000-000000000001","agent":null},"files":[{"name":"evidence.json","size":5120,"modified":1798416000},{"name":"shots/login.png","size":88211,"modified":1798416000}]}}
```

| Field | Meaning |
|---|---|
| `number` | 128 random bits, as 32 lower-case hexadecimal characters. Made by the program that the agent started |
| `kind` | `command`, `tool` for an agent tool, or `page` for a change on a page |
| `tool`, `command` | One of the four, and the words of a line of the fixed list |
| `args` | In the order given. `["--name","value"]`, `["--flag"]`, or `["","value"]` for one without a name |
| `stdin` | The number of a file in `files` when an argument is `-`, otherwise `null` |
| `from` | What the agent's folder and environment say. **A claim**, and there is no field for the Mac |
| `files` | What follows the line, in this order: name, size in bytes, and when it was last changed, in Unix seconds |

- For `tool`, `command` is the tool's name, such as `floor_say`, and `arguments` takes the place of `args`: the object that the session sent.
- For `page`, `method`, `path` and `headers` take the place of `command` and `args`, and the body is file 0.
- **Words are taken apart on the joined Mac, by the fixed list** of the Mac with the records: `--name value` and `--name=value` are the
  same, and after `--` everything is a value. A separate word that begins with `-` is no value, unless it is `-` alone. The tools read their
  arguments in the same way.
- **The Mac with the records builds the tool's words anew**, and never passes on a line of words that it got: every named one as
  `--name=value`, then `--`, then the ones without a name. So the check and the tool cannot read the same words differently.

### The answer

```json
{"answer":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","state":"ended","exit":0,"stdout":412,"stderr":0,"files":[]}}
```

Then come the bytes: standard output, standard error, the files. `state` is one of [five words](#after-a-break). For a tool, standard
output is its reply. For a page there are `status` and `headers`, and standard output is the body.

**The joined Mac prints both outputs as they are and ends with the same exit code.** What it says itself goes to standard error, in one
line, and with `--json` also to standard output as `{"error":"…"}`. It uses these codes, which none of the four tools uses for a
command that ran, with 75 and 78 as in the other agreement:

| Code | When | Was anything done? |
|---|---|---|
| 64 | Words that the fixed list cannot read, such as an option without its value | No |
| 69 | The Mac with the records cannot be reached, or Millryte does not run on this Mac | No |
| 74 | It ran, but its files could not be written here. `millryte call <number>` gets them again | Yes |
| 75 | Not now: an update, a move of the records, or a call that never arrived | No |
| 76 | **The end is not known** | Perhaps. The message says how to look |
| 77 | Not allowed from another Mac, or this Mac is no longer approved | No |
| 78 | The versions don't fit, or `mac.json` cannot be read | No |

A refusal has its reason as a word for programs and as a text for people. The text names Macs by name, and the joined Mac prints it
unchanged:

```json
{"refused":{"code":"not_allowed","text":"`floor serve` cannot be run from another Mac. Nothing was done."}}
```

| `code` | Exit code |
|---|---|
| `not_allowed`, `not_approved`, `sign_off` | 77 |
| `updating`, `moving` | 75 |
| `file`, `too_large`, `unknown_kind`, `malformed` | 64 |
| `unavailable`: the tool cannot be started there | 69 |

An unknown `code` is shown with its text and ends with 77. **Refused always means that nothing was done.**

**An agent's connection** (`millryte mcp`, `floor mcp`, `rulebook mcp`) works on a joined Mac as in
[the MCP process](tool-agreement.md#the-mcp-process), with one difference: instead of starting a server for a request, it sends a call,
and the Mac with the records starts that server, by steps 1 to 4 there. The 45 seconds, the order and "passed on once" hold. What the table
above says with an exit code, it says as a result with `isError`. `initialize` and `tools/list` are answered from
`{"list":{}}`, and from the kept list while the link is down, so a session never loses its tools over it.

**`--help`, and `--version` where the list does not have it**, are answered by the tool on the joined Mac, and so is a command without its second word, such as
`drafting-desk sheet`. They open no store. `review-desk draft show --version 2` is an ordinary argument.

### Pages

On a joined Mac, Millryte holds the tools' usual ports, on that Mac only, and passes each request on.

- **It checks `Host` and `Origin` itself**, by [the table](tool-agreement.md#1-ports-and-names) and with its own names. On the other side
  `Host` becomes the tool's `address`, and `Origin`, if there was one, too. In answers, that address becomes the one the browser asked.
  So a [custom name](custom-hosts.md) needs to be known on its own Mac only.
- **`GET` and `HEAD` are `page` exchanges.** They have no number, and their answer has no limit in size or time, so live parts of a page stay open.
- **Everything else is a call**, with a number, of kind `page`. If its end is not known, the page gets `502` with a text that says so.
  The browser is never asked to send it again.
- While the link is down, every request gets `503` and a page that names the Mac and tries again by itself.

```json
{"page":{"tool":"floor","method":"GET","path":"/wall","headers":[["accept","text/html"],["cookie","…"]]}}
```

**Signing in from the menu.** The joined Mac sends `{"sign_in":{"tool":"floor"}}`. The other one gets a link from its tool as in
[part 7](tool-agreement.md#7-the-sign-in-link) and answers `{"sign_in":{"fragment":"sign-in=…"}}`: only what stands after `#`. The joined
Mac's app puts it behind its own address and opens it. It never shows it, logs it or gives it to a command. For the rulebook without a
passphrase, a Mac that may not sign off gets no `setup` link, and the plain page opens.

*Test.* One command of each tool on both sides: same output, same exit code. Send a line of each kind that is too long, cut, unknown or
not JSON: a refusal, and nothing changed. A value such as `--db=x` for `--title` arrives as a title.

## 2. Who made it

Today a tool finds out who calls it from its folder and its environment. For a call from another Mac both would be wrong. So **Millryte
says it, in one JSON object**, the same for all four tools:

```json
{"format":1,"mac":"3b6a…64 characters…","mac_name":"Laptop","here":false,"project":"bakery","workspace":"9f2c1a7b","session":"5f0e1d2c-0000-4000-8000-000000000001","agent":null,"sign_off":false,"call":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b"}
```

| Field | Meaning | Where it comes from |
|---|---|---|
| `format` | 1 | |
| `mac`, `mac_name` | The Mac that made the call | **The approved key** of the connection, never the call |
| `here` | `true`: made on the Mac with the records itself | Millryte |
| `sign_off` | Whether that Mac may sign off (D-2) | The approved list, read again for every call |
| `project`, `workspace` | Of the Allele session: the two folder names after `.allele/sessions/` in the agent's folder | The call's `from` |
| `session` | `ALLELE_SESSION_ID`, or else `CLAUDE_CODE_SESSION_ID` | The call's `from` |
| `agent` | `FLOOR_AGENT` for the Floor, `RULEBOOK_AGENT` for the rulebook | The call's `from` |
| `call` | The call's number, or `null` for one made here | The call |

A command gets it in the variable `MILLRYTE_CALLER`, and so does the server that is started for an agent tool. A page request has it in
the header `Millryte-Caller`, on one line, with every character outside ASCII written as `\uXXXX`.

**What a tool does with it:**

| What it finds | What it does |
|---|---|
| No variable | What it does today. It reads its folder and its environment |
| The object | It takes **everything** from the object. Its folder and `CLAUDE_CODE_SESSION_ID` and the like say nothing, also when a field is `null` |
| The variable is there and cannot be read, `format` is unknown, or `mac` is missing | **It refuses**: a command with 78, before it opens the store, an agent tool with `isError`, a page with `400`. It never goes on as today |

- **`null` is an honest answer.** A person in a plain terminal has no project and no session. What needs one refuses and says what is missing, as
  taking a review does without a session.
- **The same project and folder on two Macs are two agents.** A tool that knows its callers again puts `mac` in front of what it uses today.
- **Show the Mac** wherever a session is shown, by the newest `mac_name` seen for that `mac`.
- **A session named in an argument is on the caller's Mac.** `review-desk review link --session` stores the caller's `mac` with it.
- `session` can change while a session goes on, after `/clear`. `project` and `workspace` don't. To find a session again, compare those first.

**Rows from before.** At the first command, tool call or start with an object that has `here:true`, a tool notes that `mac` once, as *the Mac
that rows without a Mac belong to*. It never changes it, so old rows keep the right Mac when the records move. It must do this at
every kind of call, not only at one that needs it.

**On the Mac with the records itself**, from the day its `mac.json` exists, the launcher gives each command the same object, with `here:true`, its own `mac` and
`mac_name`, `sign_off:true` and `call:null`. It fills `project`, `workspace`, `session` and `agent` from the folder and the
environment, by the rules above. A server for pages learns the same from the start line, in a field that
older tools ignore: `"mac":{"id":"c01d…","name":"Studio"}`. **A page request without the header** was made on that Mac.

**A tool that starts another tool**, as `rulebook propose --from-post` starts the Floor, passes the variable on with the lock. The launcher removes
a `MILLRYTE_CALLER` that it was given, and makes its own, **except when the update lock was handed on**, which it checks by the open file. The app
removes the variable from everything it starts before it sets its own.

*Example.* An agent on the laptop runs `rulebook applied R4 --on "PR 12" --note "…"`. The rulebook shows "bakery/9f2c1a7b on Laptop".

*Test.* In each tool: the table above, row by row, and the same two folder names from two Macs. A call whose `from` has a field `mac`, or
a page request that arrives with the header: the Mac shown is that of the key.

## 3. The one check

**One function in Millryte, on the Mac with the records, decides about everything that comes over the link** (D-8). It gets the key of the
connection, the kind of the exchange, and what is asked for. Nothing starts a tool or passes on a page request for another Mac except
with what it returns: the finished words and the finished caller object.

In this order, and each only if the one before passed:

1. The key is on the approved list **now**. This and the noting of the number are one step, so a Mac that is being removed
   either gets its call noted or is refused.
2. The line can be read, and what it asks for is on [the fixed list](#7-the-fixed-lists), every argument included.
3. A change on a page that is marked `sign-off` needs a Mac that may sign off.
4. The files are all there and within the limits.
5. **It throws away** any `MILLRYTE_CALLER` or `Millryte-Caller` that came with the call, in any spelling, and builds its own.

The joined Mac may refuse earlier, to save a trip and to give a better message. That check does not count.

**The object can only take rights away.** A tool must hold to this:

- **`sign_off:true` gives nothing.** A page change still needs that page's own sign-in, and the rulebook its passphrase. No command and no agent
  tool signs off, whatever the object says.
- **`here:false` with `sign_off` false or missing refuses** every page change that is marked `sign-off`, with `403` and a text that says where
  the right is switched on. The tool refuses this too, not only Millryte. The page shows the same instead of its button.

**What the tools cannot tell.** A program on the Mac with the records can send a page request straight to a tool's port, with a
`Millryte-Caller` of its own, or start a tool by its full path with a `MILLRYTE_CALLER` of its own. The tool cannot see that Millryte did not
make it. This is so, and it is acceptable:

| Such a program could | Is that more than it can do without? |
|---|---|
| Leave the header out | No. It is then a program on this Mac, as today, and every change needs the sign-in |
| Say `sign_off:true` | No. It gives nothing |
| Say that it is another Mac | It can put that Mac's name on what it writes, and do what only the owner may: release a review that this Mac took. Today it can write under another session's name in the same way, by its folder or `FLOOR_AGENT` |

A secret from Millryte at a tool's start would close it for the header only. Every agent runs as the user, so it could read or
borrow what a command is given. **So the name of a Mac prevents mix-ups between programs that follow the agreement.** What protects the user's
decisions is the sign-in and the passphrase. Over the link it is different: there the Mac is proved by its key.

*Example.* A changed Millryte on the laptop sends `floor serve`, which is not on the list. The answer is `not_allowed`, and no tool was started.

*Test.* With a joined side that checks nothing: each command that is left off, an unlisted argument, a page change that is not listed, one marked
`sign-off`, and a header in odd spelling. Switch the right off while a page is open: the next click is refused.

## 4. Versions

The first stream after connecting carries one line each way, of at most 16 KB. No other stream is opened before both have been compared.

```json
{"hello":{"link":1,"oldest":1,"millryte":"0.18.0","tools":{"drafting-desk":"0.24.0","review-desk":"0.5.0","floor":"0.8.0","rulebook":"0.3.0"}}}
```

`link` is the newest version of this agreement that a side speaks, and `oldest` the oldest. The other versions are for messages to
people only, and nothing is decided by them. The Mac with the records may add `host`, its present name on the network.

| Mine and theirs | What happens |
|---|---|
| Each `link` is at least the other's `oldest` | They fit, and both speak the lower `link` |
| Only one side's `link` is too low | That Mac is to be updated. Every command there says so and ends with 78 |
| Both are too low, one is missing or zero, or `oldest` is above `link` | Refused, and no Mac is named |

Both sides work this out by themselves, with the same function, and there is no message about it. A connection that does not fit is closed with the reason `versions`.

"Laptop has an older Millryte that Studio cannot work with. Update Millryte on Laptop. Nothing was done."

**A Millryte must speak the version before its newest one**, so two that are one release apart always fit.

**The number rises only when an older reader would do something wrong.** The rest is a small difference and works:

| What is new on one side | What the other does |
|---|---|
| A field in a line | Ignores it. A field that must not be ignored needs a new `link` |
| A kind of exchange, or a word for a refusal or a state | Answers `unknown_kind`, or treats the word as the text beside it says. An unknown `state` is `unknown` |
| A command, argument or agent tool, on the Mac with the records | It works at once, because the joined Mac reads the words by the list that it was sent |
| A command or argument, only on the joined Mac | Refused as not allowed. If the joined Mac's own list has it, the text says to update the Mac with the records |
| The rows in a store | Nothing. Only the Mac with the records opens them |

The caller object has a `format` of its own, and tools and app come in one bundle. So a tool never meets a format from another release.

**What the tests must pair.** The last release and the new version, **each in both roles**, with both built to take the same test settings:

| Mac with the records | Joined Mac | What this has to show |
|---|---|---|
| New | Last release | Every command of the last release still works. An unknown field from the new side does no harm |
| Last release | New | A new command is refused with the name of the Mac to update. A new field or kind breaks nothing |
| New, `link` raised | Last release | Still fits, at the lower number |
| `oldest` above the other's `link`, both ways round | | 78, the right Mac is named, no tool started |

On one Mac, the launcher, the MCP process and the app can be one release apart too, and are paired in the same way.
Before the first release with a link there is nothing to pair: an app without it has no key and cannot be approved.

## 5. Call numbers

The program that the agent started makes the number: the launcher, the MCP process, or the app for a change on a page. The Mac with the
records keeps numbers in `~/.millryte/calls.db`, mode 0600, and the files of a call in `~/.millryte/calls/`, mode 0700. **The key is the Mac and
the number together**, so one Mac cannot ask for another's calls.

| When | What is written, and on the disk before anything goes on |
|---|---|
| The check has passed | `arrived`: Mac, number, tool, command, time, and a SHA-256 of the arguments. **Never the arguments themselves**, which can hold what the user typed |
| The update lock is held, just before the tool starts | `started` |
| The tool has ended | `ended`, with exit code, both outputs and files |

- **A number that is known never runs again.** Whatever arrives under it gets the answer that an `ask` would get.
- **Results are kept for 24 hours, numbers for 30 days.** An `ask` for an older one is answered `too_old`.
- **When the app starts**, whatever is still `started` becomes `unknown`, and `arrived` becomes `never`, because the lock was not held and no tool ran.
- Before the app quits, it lets running calls end, for up to 30 seconds. It ends [waiting ones](#8-commands-that-wait) at once.
- An update that needs the lock waits for running calls, as for any command. A call that arrives meanwhile waits up to 45 seconds, then is refused with `updating`.
- **Numbers and results move together with the records.** A move starts only when no call is `arrived` or `started`. Calls are refused with
  `moving` from then until the new Mac has taken over (D-14).

### After a break

The connection can break at any moment. **The joined Mac never sends the call again.** It connects again and asks:

```json
{"ask":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","age":12,"wait":true}}
```

`age` is how many seconds ago the number was made, so that the clocks of the two Macs do not matter. With `wait`, the answer to a call that still
runs comes when it has ended. The answer has the form of every other, with one of these states:

| `state` | What happened | What the agent gets |
|---|---|---|
| `ended` | **It ran** | Its output and exit code, as if nothing had happened. After 24 hours only that it ran, and its exit code |
| `never` | **It never arrived.** The number is now noted, so that a late arrival is not run either | 75: "The link to Studio broke before the call arrived. Nothing was done. You can run it again." |
| `unknown` | **It started, and its end is not known** | 76: "… It may have been done. Look before you repeat it", and for a tool with a search, which one |
| `running` | It runs. Only without `wait` | |
| `too_old` | Nothing is known | 76 |

```mermaid
stateDiagram-v2
  [*] --> arrived: the check passed
  [*] --> never: asked for, and not known
  arrived --> started: lock held
  arrived --> never: the app ended
  started --> ended: the tool ended
  started --> unknown: the app ended first
  never --> [*]
  ended --> [*]
  unknown --> [*]
```

**If it cannot connect again** within 60 seconds, or within what is left of an agent tool's 45, the joined Mac does not know either. It ends with
76 and "The link to Studio broke. The call may have been done. When the link is back, `millryte call 7f3a…` says what became of it." If
**no byte of the call had left**, it is 69, and nothing was done.

**`millryte call <number>`** asks without `wait` and gives the answer again, output, files and exit code. It works for this Mac's own calls.

*Test.* Cut the link before the line, inside the files, after `arrived`, while the tool runs, and inside the answer. Kill either app at each of these
places. Then the tool ran once or not at all, and the agent was told which. Deliver a call late, after its `ask`: it does not run.

## 6. Files

**The Mac with the records never reads or writes a path that the other Mac names** (D-11). It gets names and contents.

**In.** The joined Mac reads the files that the agent named in the arguments that the fixed list marks, or that such a folder holds by the pattern in the list, and no others.
If the JSON that names them cannot be read, only that file is sent, and the tool says what is wrong with it.

- It opens them all and checks the sizes before it sends anything. One that is missing, is no plain file, cannot be read, or makes the call too
  large is refused with 64, and the message has its path as the agent wrote it. Nothing was recorded.
- `-` means standard input, where the list allows it, and for one argument only. A command that does not take it gets an empty one.
- The Mac with the records writes them into a folder made for this call, with random letters in its name and mode 0700, and puts those paths
  into the tool's words. **A `name` is one or more plain parts with `/` between.** One that is empty, begins with `/`, or has a part
  `.` or `..` or a control character is refused. The time of the last change is set as sent, because
  `drafting-desk linear refresh` takes it for the time of fetching.
- The folder is the tool's working folder too, and is empty except for these. **No tool may use its working folder for anything else** when `here` is `false`.
- **When the tool has ended, what came in is deleted.** A tool that needs a file later makes a copy beside its store, so that it moves with the records. Review Desk does this for
  evidence, whole, before the row is written. Drafting Desk already keeps its pictures in its store.

**Out.** Some commands write a folder. The tool writes it into the call's folder, and the joined Mac gets the files and writes them where
the agent said. It knows the place, `docs/desk/*` or `docs/solution/*` below `--repo`, from its list, and takes nothing else.

- `--repo` is always filled in on the joined Mac, with the agent's folder if it was left out, and must be a folder there, before the call is sent.
- It writes a new folder beside the old one and then exchanges them, as Drafting Desk does. If that fails, the old one stays, and the command ends with 74.

**In outputs**, the joined Mac replaces the path of the call's folder with the path that the agent gave. The answer has it as `"folder"`.

*Example.* `review-desk evidence put --review 7 --file run/evidence.json` on the laptop. `--dir` was left out, so it is `run`. The joined Mac reads the JSON and
finds `shots/login.png` in it, sends both files, and Review Desk shows the picture. Any other file in `run` stays where it is.

*Test.* A missing file, one that is too large, a link that leads out of the folder, and a name with `..`: refused, nothing recorded, and named. A path in
an argument that is not marked is passed on as text and never opened.

## 7. The fixed lists

Three lists say what may come from a joined Mac. **What is not on them is refused** (R-14). The Mac with the records decides by its own. A joined Mac
asks for them with `{"list":{}}` after each hello, and keeps them. They change only with a new app there, and that ends the connection.

| List | Where it is |
|---|---|
| Commands and their arguments | Below, until the app has it as a file: `Contents/Resources/mac-commands.txt`, in this same form. From then on the file is the only list, and this page points to it |
| Agent tools and their arguments | `agent-tools.txt`, [as it is](tool-agreement.md#one-connection-for-all-four), all of it |
| Changes on pages | Below, and then in the same file |

The lists are files of their own. **`resources/millryte.json` gets no new field:** the app of the last release refuses a table with a
field that it does not know, and could then not install the update.

**A tool is in the first and third list only once its version follows [part 2](#2-who-made-it).** An older one would take the folder of the
call for the agent's. The build checks it: each bundled tool that has a line here must refuse a `MILLRYTE_CALLER` that cannot be read.

### Commands

Each line has how it is run, the tool, the words of the command, and then every argument that is allowed.

| Written | Meaning |
|---|---|
| `read`, `write` | Whether it may change the store. Marking something as read or as seen is a change. It decides nothing. It is for the text after a call whose end is not known |
| `here` | Runs on the joined Mac, with its own copy of the tool. It opens no store |
| `<NAME>`, `[NAME]` | A value without a name, needed or not |
| `--lesson` | Without a value |
| `--topic=` | With a value. It can be given more than once if the tool allows that |
| `--png=<` | A file to send |
| `--file=<-` | A file to send, or `-` for standard input |
| `--file=<!` | A file to send, and the command is allowed only with it |
| `--dir=<*/linear-links.jsonl` | A folder, of which the files that match are sent, and no others |
| `--dir=<@--file:evidence[].file,evidence[].thumb` | A folder, of which those files are sent that the JSON in `--file` names in these two places. Left out, it is the folder of that file |
| `--repo=>docs/desk/*` | A folder to write to. What may come out is one folder of this name in it |
| `waits:--in` | With this argument it is a [command that waits](#8-commands-that-wait) |

`--json` is allowed for every command of the Floor, the rulebook and Review Desk. `--db` and `--help` are never sent, and
`--version` only where a line has it. **No command
needs the right to sign off, because no command signs off.**

```text
read  floor guide
write floor join --project= --area= --follow=
write floor brief
read  floor who --project=
write floor topics --project= --all
write floor topic <NAME> --about=
write floor follow <TOPIC>
write floor unfollow <TOPIC>
write floor threads <TOPIC>
read  floor search <TEXT>
write floor say <BODY> --topic= --evidence= --lesson
write floor reply <ID> <BODY> --lesson
write floor lesson <ID>
write floor read <ID>
write floor useful <ID> --why=
write floor inbox --wait --timeout= waits:--wait
write floor ask <BODY> --to=
write floor depend <ITEM>
write floor change <ITEM> <BODY> --supersedes= --affects= --evidence=
write floor ack <ID> --did= --no-effect=
write floor close <ID> --why= --by=
write floor reopen <ID>
read  floor report --since= --after= --in= waits:--in
read  floor session <ID> --since= --limit=
write floor notices [TURN]
write floor freeze --project=
write floor thaw --project=

read  rulebook guide
read  rulebook for <PROJECT> <STAGE> --proposed
read  rulebook list --state= --project=
read  rulebook show <RULE>
write rulebook propose --statement= --prevents= --stages= --scope= --why= --evidence= --from-post=
write rulebook reword <RULE> --statement= --prevents= --stages= --scope=
write rulebook evidence <RULE> <TEXT>
write rulebook argue <RULE> <TEXT>
write rulebook applied <RULE> --on= --note=
write rulebook hindered <RULE> --on= --note=
write rulebook name <NAME> <PROJECT>

write review-desk review open --repo= --pr= --head= --title= --ticket= --ticket-url= --changed-lines= --not-checked= --ledger= --session= --diff-unchanged
write review-desk review link --review= --session= --ledger= --github-review=
read  review-desk review find --repo= --pr=
write review-desk review requested --repo= --pr= --requested-at= --withdrawn
write review-desk review nit-ticket --review= --ticket=
write review-desk review fresh-session --review= --declined=
write review-desk review out-of-play --repo= --pr= --reason=
write review-desk review in-play --repo= --pr=
read  review-desk review show --review=
write review-desk brief put --review= --file=<-
read  review-desk brief problem-statement --review=
write review-desk layer set --review= --layer= --state= --detail= --fact= --clear-facts
write review-desk draft put --review= --file=<- --sections=<- --lint=<- --drafting --after-edit=
read  review-desk draft show --review= --version=
read  review-desk draft versions --review=
read  review-desk draft handover --review=
write review-desk draft posted --review= --github-review=
write review-desk repo pr-assets --repo= --folder=
write review-desk evidence put --review= --file=<- --artifact= --dir=<@--file:evidence[].file,evidence[].thumb
read  review-desk evidence show --review= --run=
write review-desk finding add --review= --file=<- --evidence=
write review-desk finding edit --review= --finding= --evidence= --clear-evidence
write review-desk finding link --review= --finding= --github-comment=
write review-desk finding carry --review= --from= --finding= --status= --by= --checked= --commit=
write review-desk finding became --review= --finding= --status= --by= --checked= --commit=
write review-desk finding set --review= --finding= --disposition= --reason=
write review-desk outcome add --review= --finding= --kind= --by= --detail= --at=
write review-desk provenance sources --review= --file=<-
write review-desk provenance criteria --review= --file=<-
write review-desk provenance changes --review= --file=<-
write review-desk provenance lint --review= --file=<-
read  review-desk provenance show --review=
write review-desk round commits --review= --base=
read  review-desk round list --repo= --pr=
read  review-desk rules list --repo=
write review-desk rules propose --statement= --prevents= --stages= --scope= --why= --finding=
write review-desk post <REVIEW> --session= --go-ahead-at= --go-ahead-file=<-
write review-desk harvest --repo= --review=
write review-desk message list --review= --unread
write review-desk message read --review= --seq= --session=
write review-desk message reply --review= --step= --body= --answer=<- --to=
read  review-desk work list --review= --repo=

write drafting-desk session new --title= --ticket= --source-file=<- --source-text= --tier= --project= --area= --hold=
read  drafting-desk session list
read  drafting-desk session show <SLUG>
read  drafting-desk session desk <SLUG>
write drafting-desk session set --session= --pr=
write drafting-desk session suggest-close --session= --outcome= --reason=
write drafting-desk req add --session= --kind= --origin= --quote= --text= --key= --spec-kind= --spec-text= --held
write drafting-desk req amend <TARGET> --session= --text= --reason= --ruling= --cause=
write drafting-desk req intent <TARGET> <TEXT> --session=
write drafting-desk sheet add --session= --kind= --title= --body-file=<- --mermaid-file=<- --author= --supersedes= --section= --alias= --depends= --req= --illustrates=
write drafting-desk sheet place <TARGET> --session= --section=
write drafting-desk sheet revise <TARGET> --session= --body-file=<- --mermaid-file=<-
write drafting-desk decision add --session= --title= --context= --chosen= --rejected= --supersedes= --resolves= --kind= --alias= --repo= --depends= --req= --illustrates=
write drafting-desk section set <KEY> --session= --template= --heading= --intro= --summary= --hide --show
read  drafting-desk section list --session=
write drafting-desk point add --session= --section= --label= --scope --title= --question= --context= --option= --options-file=<- --req=
write drafting-desk point heard <POINT> --session= --option= --said=
read  drafting-desk point list --session=
write drafting-desk entry add --session= --section= --kind= --text= --detail= --tag= --point=
write drafting-desk entry set <TARGET> --session= --text= --detail= --tag=
write drafting-desk figure add --session= --section= --png=< --title= --caption= --tag= --point=
write drafting-desk figure set <TARGET> --session= --caption= --tag= --point=
write drafting-desk ref add <AT> --session= --section= --note= --point= --to= --role=
write drafting-desk project new <SLUG> --title= --spec= --scope=
read  drafting-desk project list
read  drafting-desk project show <SLUG>
read  drafting-desk project check <SLUG> --strict
read  drafting-desk project export <SLUG> --repo=>docs/solution/* --accept-findings=
write drafting-desk ruling add <REFERENCE> --project= --who= --date= --quote= --url= --key= --source=
read  drafting-desk ruling list --project=
write drafting-desk question add <REFERENCE> --project= --question= --owner= --state= --url= --key=
write drafting-desk question set <REFERENCE> --project= --question= --owner= --state= --answer= --answered-by= --answered-on= --ruling= --url= --key=
read  drafting-desk question list --project=
write drafting-desk rule add --session= --alias= --statement= --layer= --mechanism= --prevents= --context= --rejected= --depends= --supersedes= --req= --illustrates=
write drafting-desk linear import --project= --dir=<*/linear-links.jsonl --area= --file=<-
write drafting-desk linear refresh --project= --file=<!
read  drafting-desk linear show --project= --area=
write drafting-desk import --session= --file=<-
write drafting-desk say [BODY] --session= --section= --ref= --proposal= --touches= --label= --body-file=<-
write drafting-desk activity [TEXT] --session= --section= --item= --clear
write drafting-desk inbox --session= --wait --timeout= waits:--wait
write drafting-desk link <TARGET> --session= --req= --illustrates
write drafting-desk withdraw <TARGET> --session= --reason=
read  drafting-desk coverage --session= --strict
write drafting-desk export --session= --repo=>docs/desk/* --with-source --accept-findings=
here  drafting-desk verify <DIR>
```

Review Desk gets two more with taking a review. Repeating either changes nothing, so both can be called again after a call whose end is not known:

```text
write review-desk review take --review= --repo= --pr= --head= --title= --ticket= --ledger= --session=
write review-desk review release --review=
```

`take` ends with 0 if this session has the review now or had it already, and with 1 if another one has it, with that Mac's name. From
another Mac the session is always the one of the caller. `release` compares the `mac` only, so any session of the Mac that took a
review can release it.

**What is left off, and why:**

| Command | Why |
|---|---|
| `serve` of all four | It opens a page on the other Mac. A joined Mac has the pages at its own ports |
| `floor mcp`, `rulebook mcp`, `review-desk mcp` | They stay on the joined Mac as the agent's connection. Each call goes over by itself, as an agent tool |
| `review-desk db path`, `review-desk db version` | They tell where the store is. That is a path on the other Mac, and nothing an agent can use |
| `review-desk harvest --from` | A folder of recorded answers, for tests. It would write made-up answers into the real record |
| `drafting-desk --db` | It names a store by its path |
| `drafting-desk linear refresh` without `--file`, with `--out` and `--workspace` | It makes a folder on the other Mac and prints commands with that Mac's paths. From a joined Mac: `linear show --area` names the tickets. Get them, and record them with `linear refresh --file` |

**Drafting Desk has no agent tools** at 0.23.9, and the commands above are all there is.

**What runs with the other Mac's means.** `review-desk post` and `harvest` use `gh` and `git` there, with the login of that Mac. The rulebook starts the
Floor there, and Review Desk the rulebook. `floor freeze`, `thaw`, `notices`, `close` and `reopen` are for the user or on the user's word. They are
allowed as on the Mac with the records, they hold for all Macs, and they decide nothing that D-2 calls signing off.

*Example.* `floor say "Orders are fixed" --topic orders --lesson` goes over as
`"command":"say","args":[["","Orders are fixed"],["--topic","orders"],["--lesson"]]`, and the Floor is started with
`say --topic=orders --lesson -- "Orders are fixed"`.

### Agent tools

All 36 of `agent-tools.txt` are allowed from a joined Mac: 19 of the Floor, 9 of the rulebook, 8 of Review Desk. That list was made so that none of
them signs off, answers for the user or changes what the user decided, and **none of them reads or writes a file**. So there is nothing to mark. A tool
that names a file later needs a mark in that list first.

These change nothing in the store: `floor_guide`, `rulebook_for`, `rulebook_list`, `rulebook_show`, `rulebook_guide`, `review_find` and
`review_read`, except that `review_read` with `messages` may note that they were read. All others are to be taken as `write`. The tools of the Floor also
note that the agent was there.

### Changes on pages

`GET` and `HEAD` are allowed for every address of the four tools. Any other request must be here, and **one that is not here is refused**, whatever the
Mac may do.

> **A change is a decision, and needs the right to sign off, if afterwards the record says that the user confirmed, chose, answered, added, changed, dismissed,
> closed, reopened, removed or allowed something in the work, or if it sets or enters the passphrase for that.**

Everything else is `free`: signing in to a page, saying that a page is in use, and asking somebody for something or telling them something, which includes asking for a review. If in doubt, it is a decision. This is wider than the three
acts that D-2 names, because an agent beside a signed-in page could otherwise choose, dismiss or answer in the user's name. Closing and reopening a thread on the Floor
is `free`, because agents may do the same with a command, and it decides nothing about the work.

```text
free      drafting-desk POST /use
free      drafting-desk POST /api/auth
free      drafting-desk POST /api/projects/{slug}/questions
free      drafting-desk POST /api/sessions/{slug}/messages
free      drafting-desk POST /api/sessions/{slug}/messages/{id}/reply
sign-off  drafting-desk POST /api/projects/{slug}/questions/{reference}/answer
sign-off  drafting-desk POST /api/sessions/{slug}/confirm
sign-off  drafting-desk POST /api/sessions/{slug}/changes
sign-off  drafting-desk POST /api/sessions/{slug}/changes/{id}
sign-off  drafting-desk POST /api/sessions/{slug}/close
sign-off  drafting-desk POST /api/sessions/{slug}/reopen
sign-off  drafting-desk POST /api/sessions/{slug}/points/{reference}/choose
sign-off  drafting-desk POST /api/sessions/{slug}/points/{reference}/heard/{id}
sign-off  drafting-desk POST /api/sessions/{slug}/points/{reference}/withdrawal/{id}
sign-off  drafting-desk POST /api/sessions/{slug}/decisions/{reference}/not-why

free      review-desk POST /api/v1/developer/sign-in
free      review-desk POST /api/v1/reviews
free      review-desk POST /api/v1/reviews/{id}/messages
free      review-desk POST /api/v1/reviews/{id}/fresh-session
sign-off  review-desk DELETE /api/v1/reviews/{id}
sign-off  review-desk POST /api/v1/reviews/{id}/dismiss
sign-off  review-desk POST /api/v1/reviews/{id}/fold
sign-off  review-desk POST /api/v1/reviews/{id}/restore
sign-off  review-desk POST /api/v1/reviews/{id}/brief/confirm
sign-off  review-desk POST /api/v1/reviews/{id}/messages/{seq}/suggestions/{suggestion}/dismiss
sign-off  review-desk POST /api/v1/reviews/{id}/findings
sign-off  review-desk PATCH /api/v1/reviews/{id}/findings/{seq}
sign-off  review-desk POST /api/v1/reviews/{id}/findings/{seq}/decide
sign-off  review-desk PUT /api/v1/reviews/{id}/draft
sign-off  review-desk POST /api/v1/reviews/{id}/draft/approve
sign-off  review-desk POST /api/v1/reviews/{id}/draft/send-back
sign-off  review-desk POST /api/v1/reviews/{id}/draft/versions/{version}/bring-back
sign-off  review-desk POST /api/v1/reviews/{id}/draft/ticket-and-approve
sign-off  review-desk POST /api/v1/reviews/{id}/held-back/ticket
sign-off  review-desk POST /api/v1/rules/{id}/promote
sign-off  review-desk POST /api/v1/rules/{id}/dismiss
sign-off  review-desk POST /api/v1/rules/{id}/retire
sign-off  review-desk POST /api/v1/rules/{id}/defer

free      floor POST /sign-in
free      floor POST /use
free      floor POST /close
free      floor POST /reopen

free      rulebook POST /use
sign-off  rulebook POST /setup
sign-off  rulebook POST /choose
sign-off  rulebook POST /unlock
sign-off  rulebook POST /decide
```

With taking a review comes `sign-off review-desk POST /api/v1/reviews/{id}/release`, the user's own release.

**A message is free, and it is no approval.** A tool stores the `mac` and the `sign_off` of that moment with each message from a page. If `sign_off` was false, it says so in both
places: on the page, "from Laptop, no approval", and to the agent, `"mac_name":"Laptop","approval":false` beside the text. An agent must not take
such a message for a yes, whatever its words are.

*Test.* One that compares the lists with the tools in the bundle, before each release: every command and argument in their `--help`, every agent
tool, and every page route that is not `GET`. Something new in a tool fails it until it is put on a list or left off by name.

## 8. Commands that wait

Three commands can wait for hours: `floor inbox --wait`, `floor report --in` and `drafting-desk inbox --wait`. From a joined Mac they are ordinary
calls. The command runs and waits on the Mac with the records, so nothing is asked over and over across the link.

- **They hold up no update.** They let go of the lock and the store between two looks, as [there](tool-agreement.md#what-a-tool-must-do). "updated, start me again"
  arrives as any other output does.
- **A short break ends nothing.** The joined Mac connects again and asks for the number with `wait`. For these it tries for two minutes and not one.
  What the command found meanwhile was marked as read, and is kept with the number, so it is given out then and not lost.
- **When nobody listens any more, the command must end**, because Drafting Desk shows "listening" for as long as it runs. The Mac with the records ends it with SIGTERM

  | When | What the agent gets |
  |---|---|
  | The agent's command was stopped, and the joined Mac sent `stop` | Nothing. It is gone |
  | The joined Mac has not been connected for two minutes | 75, from the joined Mac itself: "Studio could not be reached for two minutes. Start this again when it is back" |
  | The app quits, or that Mac is removed | 75, or 77 |

- **Only commands with a `waits:` mark are ever ended.** For any other call `stop` only means that the answer is not wanted now. It runs to its end, and its result is kept.
- **A result that nobody got** within these two minutes stays for 24 hours. The next waiting command of the same Mac and session with the same words gets it first, before a
  new one is started, and only one does. So a message that was marked as read during a break still reaches the agent, once.
- They can wait on without a limit of time. An agent tool never waits: `floor_inbox` has no `wait`.

```json
{"stop":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b"}}
```

The answer is `{"stopped":true}`, or `false` when the call goes on.

*Test.* Break the link for 20 seconds while `drafting-desk inbox --wait` waits, and write on the page in that time: the agent gets the message once. Break it for three
minutes: the page stops showing "listening", and the command ends with 75. Kill the command on the joined Mac: the process on the other one is gone within five seconds.

## 9. Notices and session states

A tool wakes a session, or asks how it is, through the Allele on its own Mac. For sessions on other Macs it asks Millryte, **in the same words**.

**Millryte's socket** is `~/.millryte/sessions.sock`, mode 0600, on the Mac with the records. It speaks `allele.ext/1`, one line of JSON each way, and
covers the sessions of **all** Macs, its own too. A tool uses it when it has a caller object or `mac` in its start line, and Allele's own
socket otherwise, as today.

| Request | What is added to Allele's own |
|---|---|
| `hello` | Nothing. Millryte answers it itself |
| `sessions_list` | Each session has `mac` and `mac_name`. Beside `sessions` stands `"macs":[{"id","name","reached":true}]`, with every approved Mac |
| `sessions_status` | The request names `mac` |
| `sessions_prompt` | The request names `mac` and `notice`, the notice's own id |
| `prompts_verify` | The request names `mac`. Today's Allele does not know it, and Review Desk then records the weaker basis, as today |

**These four and nothing else** pass from one Mac to the other. Nothing here starts, interrupts or discards a session. On the way over, the line is:

```json
{"sessions":{"op":"sessions_prompt","session_id":"9f2c1a7b-0000-4000-8000-000000000002","notice":"floor:1684:9f2c1a7b","prompt":"[From the Floor, ...] ..."}}
```

and the answer is Allele's own, unchanged, or an error of the same form with one of two new codes. A tool that does not know a code tries again later.

| Answer | State to show | What to do with a notice |
|---|---|---|
| `prompted` | | Delivered |
| `prompt_delivery_unconfirmed` | | **Counts as delivered.** It may have been typed, so it is never typed again |
| `session_busy` | Working | Try again, from 5 seconds on |
| `session_awaiting_person` | Waiting for the user | Try again when the state has changed |
| `session_not_live`, `state` is `suspended` | Suspended | Keep it, and try again when the session runs |
| `session_not_found`, or `state` is `archived` or `done` | Ended | **Drop the notice.** The post or message stays |
| **`cannot_reach`**: that Mac is away, or no Allele runs on it | **"Cannot reach Laptop"**, never "gone" | Keep it. Nothing was typed |
| **`not_known`**: the link broke after the notice was sent | As before | Ask again with the same `notice` |

- **A notice waits in the tool's own store**, on the Mac with the records, until the answer says delivered or ended (D-15). There it survives every restart. Millryte
  keeps no queue. **So a move of the records takes the waiting notices along** with the stores (DEV-2006), and the new Mac sends them. Their ids stay the same, and each Mac keeps its own list
  of the ids that it delivered, so none is typed twice because of a move. So after two days away a session gets one notice with what is new then, and not fifty old ones.
- **`notice` is what makes it once.** The Mac with the session notes it in `~/.millryte/notices.db`, on the disk, before it asks Allele, and Allele's answer after. If an
  id comes again that was delivered, it gives the same answer and types nothing. If it was noted and has no answer, because Millryte ended in between, that is
  `prompt_delivery_unconfirmed`. Any other answer means that nothing was typed, and the same id may be tried again. Ids are kept for 30 days.
- **While an answer is `not_known`, the tool sends that session nothing else**, and keeps the text of that notice as it was. An id always has the same text.
- An id is made by the tool, up to 200 plain characters, and begins with the tool's name. It names one notice to one session.
- **A notice needs an Allele that looks for unsent text** (`unsent_text` in `prompt_guards`). The Millryte beside it checks that, and answers `cannot_reach` with a text that
  says to update Allele.
- `prompt` follows Allele's own rules: up to 4,000 characters, and a first line that says who writes, and that it is not the user.
- **An answer is waited for** up to 60 seconds, because Allele waits until it has seen the session start. Each Mac is asked by itself, so one that is away does not slow
  down the others. For one that is not connected the answer is `cannot_reach` at once.
- The Mac of a session is the `mac` that was stored with it. The first eight characters of Allele's session id are the `workspace`, and that together with the Mac and the
  project finds the agent again.

*Example.* A question is asked on the page of review 7, whose agent is on the laptop. The laptop sleeps, and the page says "Cannot reach Laptop. The question waits." An
hour later the laptop is back, and the agent gets the question between two turns.

*Test.* Every row, with an Allele that answers it. Kill either Millryte before, during and after the prompt: the session gets the notice once, or, for a
kill during it, at most once.

## 10. Normal mode

**On a Mac without `mac.json` nothing changes**, and a test must show it:

- The launcher looks for the file once, and otherwise does what it does today. It gives no tool a `MILLRYTE_CALLER`, and always removes one that it was given.
- The start line has no `mac`. No socket `sessions.sock`, no `calls.db`, no listener on the network.
- Every output, exit code and row in a store is the same as before. A tool without Millryte behaves as today too.

**The version of [the other agreement](tool-agreement.md#changing-this-agreement) stays 1.** A tool may ignore the new field in the start line. The variable and
the header appear only on Macs that were joined, for which all tools come in the same bundle and know them. The link has its own number, also 1.

*Test.* All tests of the last release pass unchanged. Compare the environment, the start line and the files in `~/.millryte` before and after, on a Mac that never joined.

## Chosen, not measured

These numbers are a first choice. Nobody has measured them between two real Macs. The ticket named here does, and changes them here if they are wrong.

| What | Now | Measured in |
|---|---|---|
| Connecting again after a break | 60 seconds, and two minutes for a command that waits | DEV-1995 |
| Until a waiting command is ended, because its Mac is away | Two minutes | DEV-1995 |
| How long results and numbers are kept | 24 hours, 30 days | DEV-1995 |
| Running calls when the app quits | 30 seconds | DEV-1995 |
| The line of an exchange | 1 MB | DEV-1995 |
| The files of one call, or of one answer | 64 MB together | DEV-1996 |
| The answer to a notice, and the first new try | 60 seconds, 5 seconds | DEV-1997 |

The 45 seconds for an agent tool are not among them. They come from [the MCP process](tool-agreement.md#the-mcp-process).

## Limits

- **Agents run as the user, on every Mac.** An agent on a joined Mac can do there what an agent on the Mac with the records can do with these commands, except sign off. It can
  say a wrong project or session, as today. It cannot say a wrong Mac.
- **A joined Mac that is lost or taken over** can use the lists until it is removed. Removing it holds from the next call on. A call that was already noted runs to its end.
- **What was read on a joined Mac stays there** after it is removed: pages in the browser, outputs in a session, exported files.
- **A call whose end is not known** has to be looked up by the agent. Only a tool could undo it.
- **If the Mac with the records is off, nothing works** on the joined ones. That is chosen (R-15).
- Results are on the disk of the Mac with the records for 24 hours, readable by its user only.

## Changing this agreement

[What is a small difference](#4-versions) needs no new number: write it here, and change both sides in one release. Anything else raises `link`, here first. The version before
stays spoken, and `oldest` follows one release later. A new command, argument or page change needs its line in [the lists](#7-the-fixed-lists), or its reason
for being left off.
