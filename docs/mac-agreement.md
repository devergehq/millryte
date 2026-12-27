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
{"format":1,"role":"joined","id":"3b6a…64 characters…","name":"Laptop","records":{"id":"c01d…64 characters…","name":"Tower"},"macs":[]}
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

**The tools refuse it too, and not only the launcher.** Whenever a tool is about to open a store outside safe mode, it looks at `mac.json` in
Millryte's folder. If the Mac is `joined`, or the file cannot be read, it refuses with 78, or with `isError`, and creates nothing. That also reaches the programs that were already
running when the Mac was joined: an agent's MCP process can be many releases old and knows nothing of this file, but it starts the tool that is in the app now.

**`mac.json` is read again for each command, each request of an agent and each page request**, never kept. **The role changes in one step**, with the update lock held alone, as when a
store changes version: commands wait, the four tools stop, the file is written, `swaps` in the journal goes up by one, and the lock is let go. So no command is halfway through a
store at that moment, and a waiting command ends at its next look with "updated, start me again". This holds for joining, for leaving, and for both Macs in a move.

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
| `{"got":{...}}` | Joined Mac | The agent was given the answer to this call ([part 8](#what-was-read-and-never-arrived)) |
| `{"list":{}}` | Joined Mac | The [fixed lists](#7-the-fixed-lists) and the agent tools with their descriptions |
| `{"page":{...}}` | Joined Mac | A page or a part of one, to read. No number |
| `{"sign_in":{"tool":"floor"}}` | Joined Mac | A sign-in link, for a click in its menu |
| `{"sessions":{...}}` | Mac with the records | A question or a notice to the other Mac's Allele ([part 9](#9-notices-and-session-states)) |

An unknown kind is answered with `{"refused":{"code":"unknown_kind","text":"…"}}`. A line is at most 1 MB, and everything announced
after one at most 64 MB together. A call that is larger is refused. [An answer that is larger](#the-answer) says so.

### The call

```json
{"call":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","kind":"command","tool":"review-desk","command":"evidence put","args":[["--review","7"],["--file",{"file":0}],["--dir",{"files":[1]}]],"stdin":null,"start_within":41,"from":{"project":"bakery","workspace":"9f2c1a7b","session":"5f0e1d2c-0000-4000-8000-000000000001","agent":{"floor":null,"rulebook":null}},"files":[{"name":"evidence.json","size":5120,"modified":1798416000},{"name":"shots/login.png","size":88211,"modified":1798416000}]}}
```

| Field | Meaning |
|---|---|
| `number` | 128 random bits, as 32 lower-case hexadecimal characters. Made by the program that the agent started |
| `kind` | `command`, `tool` for an agent tool, or `page` for a change on a page |
| `tool`, `command` | One of the four, and the words of a line of the fixed list |
| `args` | In the order given. `["--name","value"]`, `["--flag"]`, or `["","value"]` for one without a name |
| `stdin` | The number of a file in `files` when an argument is `-`, otherwise `null` |
| `start_within` | How many seconds the call may still wait before its tool starts, counted from when the line arrives: what is left of the 45 for an agent tool, of 60 for a command or a change on a page. After that it is refused with `updating` and never runs. So a call cannot start after the agent has given up on it |
| `from` | What the agent's folder and environment say. **A claim**, and there is no field for the Mac |
| `files` | What follows the line, in this order: name, size in bytes, and when it was last changed, in Unix seconds |

- For `tool`, `command` is the tool's name, such as `floor_say`, and `arguments` takes the place of `args`: the object that the session sent.
- For `page`, `method`, `path` and `headers` take the place of `command` and `args`, and the body is file 0.
- **Words are taken apart on the joined Mac, by the fixed list** of the Mac with the records: `--name value` and `--name=value` are the
  same, and after `--` everything is a value. `--json` may also stand before the words of the command, as in `floor --json who`, and is sent like any other argument. A separate word that begins with `-` is no value, unless it is `-` alone. The tools read their
  arguments in the same way.
- **The Mac with the records builds the tool's words anew**, and never passes on a line of words that it got: every named one as
  `--name=value`, then `--`, then the ones without a name. So the check and the tool cannot read the same words differently.

### The answer

```json
{"answer":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","state":"ended","exit":0,"stdout":412,"stderr":0,"files":[]}}
```

Then come the bytes: standard output, standard error, the files. `state` is one of [six words](#after-a-break). For a tool, standard
output is its reply. For a page there are `status` and `headers`, and standard output is the body.

**An answer that is too large** is no refusal, because the call ran: it is `ended`, with the exit code, the sizes and `"too_large":true`, and no bytes follow. The joined Mac ends with 74 and says that it
ran, with which exit code, and how large the output is.

**The joined Mac prints both outputs as they are and ends with the same exit code.** What it says itself goes to standard error, in one
line, and with `--json` also to standard output as `{"error":"…"}`. It uses these codes, which none of the four tools uses for a
command that ran, with 75 and 78 as in the other agreement:

| Code | When | Was anything done? |
|---|---|---|
| 64 | Words that the fixed list cannot read, such as an option without its value. **The one difference in exit codes:** on the Mac with the records the tool itself says so, with 2, or 1 for Review Desk | No |
| 69 | The Mac with the records cannot be reached, or Millryte does not run on this Mac | No |
| 74 | It ran, but its files could not be written here, and `millryte call <number>` gets them again. Or its output is too large to send, and then nothing gets it | Yes |
| 75 | Not now: an update, a move of the records, a call that never arrived, or a waiting command that was ended | No |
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
| `unavailable`: the tool cannot be started there, or the call cannot be noted | 69 |

An unknown `code` is shown with its text and ends with 77. **Refused always means that nothing was done.**

### From the agent to the Millryte on its own Mac

The launcher and the MCP process give their calls to the Millryte on their own Mac, at `~/.millryte/calls.sock`, mode 0600. It is a socket of its own, because `app.sock` takes one short line. **What is said
there is the same as between the Macs:** a connection stands for a stream, and begins with a [`hello`](#4-versions) each way, so that a launcher or an MCP process that is a release older or newer is judged by the same rule. Then
comes one exchange, `call`, `ask`, `stop`, `got` or `list`, with its bytes. The app passes it on and changes nothing in it.

1. The launcher reads `mac.json`, then the journal under the shared lock, as [today](tool-agreement.md#the-launcher). While commands must wait on this Mac, it waits, for up to 60 seconds, and ends with 75. **It lets the lock
   go before it sends the call**: no store is opened here, and an update of this Mac must not wait for the other one.
2. It connects. If the app is not there, it tries again for 10 seconds, because the app may just be restarting, and then ends with 69. Nothing was done.
3. If the connection to the app breaks after the call was sent, it connects again and [asks](#after-a-break), as over the link.
4. If the launcher or the MCP process is gone before the call has ended, the app notices that the connection was closed, and sends `stop`.

If the versions do not fit here, the text says to open a new session, because the older one is a program that is still running.

**An agent's connection** (`millryte mcp`, `floor mcp`, `rulebook mcp`) works on a joined Mac as in [the MCP process](tool-agreement.md#the-mcp-process), with one difference: instead of starting a server for a
request, it sends a call, and the Mac with the records starts that server, by steps 1 to 4 there. The 45 seconds count from when the agent's request arrived, over both Macs together. The order and "passed on once" hold. What
the table above says with an exit code, it says as a result with `isError`.

**`initialize` and `tools/list` are answered from the list** that the Mac with the records sends, and from the kept one while the link is down, so a session never loses its tools over it:

```json
{"list":{"commands":"read  floor search <TEXT>\n","pages":"free      floor POST /use\n","agents":{"floor":{"initialize":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"floor","version":"0.8.0"},"instructions":"…"},"tools":[{"name":"floor_search","description":"…","inputSchema":{"type":"object"}}]}}}}
```

`commands` and `pages` are the text of the two lists. `agents` has, for each tool that has a server, its own answer to `initialize`, and the tools of its `tools/list` that `agent-tools.txt` allows. A tool that gave no answer there
is left out, and is then as [there](tool-agreement.md#one-connection-for-all-four).

**`--help`, `-h`, `-V`, the word `help`, and `--version` where the list does not have it**, are answered by the tool on the joined Mac, and so is a command without its second word, such as
`drafting-desk sheet`. They open no store. `review-desk draft show --version 2` is an ordinary argument.

### Pages

What a page exchange may say is in [part 3](#what-a-page-request-may-say). What is kept of a change on a page is in [part 5](#5-call-numbers), and it is less than for a command.

On a joined Mac, Millryte holds the tools' usual ports, on that Mac only, and passes each request on.

- **It checks `Host` and `Origin` itself**, by [the table](tool-agreement.md#1-ports-and-names) and with its own names. On the other side
  `Host` becomes the tool's `address`, and `Origin`, if there was one, too. In answers, that address becomes the one the browser asked.
  So a [custom name](custom-hosts.md) needs to be known on its own Mac only.
- **`GET` and `HEAD` are `page` exchanges.** They have no number, and their answer has no limit in size or time, so live parts of a page stay open.
- **Everything else is a call**, with a number, of kind `page`. If the answer got lost, the joined Mac [asks](#after-a-break), and the page gets `502` with a text: "This was done. Load the page again", or "It is not known whether this was done. Load the page again and look".
  A sign-in whose answer got lost has to be done again, because the cookie is kept nowhere. The browser is never asked to send anything again.
- While the link is down, every request gets `503` and a page that names the Mac and tries again by itself.

```json
{"page":{"tool":"floor","method":"GET","path":"/wall","headers":[["accept","text/html"],["cookie","…"]]}}
```

**Signing in from the menu.** The joined Mac sends `{"sign_in":{"tool":"floor"}}`. The other one gets a link from its tool as in
[part 7](tool-agreement.md#7-the-sign-in-link) and answers `{"sign_in":{"fragment":"sign-in=…"}}`: only what stands after `#`. The joined
Mac's app puts it behind its own address and opens it. It never shows it, logs it or gives it to a command. For the rulebook without a
passphrase, a Mac that may not sign off gets no `setup` link, and the plain page opens.

*Test.* One command of each tool on both sides: same output, same exit code. The same with `--json` before the words, for the three tools that have it. Send a line of each kind that is too long, cut, unknown or
not JSON: a refusal, and nothing changed. A value such as `--db=x` for `--title` arrives as a title.

## 2. Who made it

Today a tool finds out who calls it from its folder and its environment. For a call from another Mac both would be wrong. So **Millryte
says it, in one JSON object**, the same for all four tools:

```json
{"format":1,"mac":"3b6a…64 characters…","mac_name":"Laptop","here":false,"project":"bakery","workspace":"9f2c1a7b","session":"5f0e1d2c-0000-4000-8000-000000000001","agent":{"floor":null,"rulebook":null},"sign_off":false,"call":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","lost":[]}
```

| Field | Meaning | Where it comes from |
|---|---|---|
| `format` | 1 | |
| `mac`, `mac_name` | The Mac that made the call | **The approved key** of the connection, never the call |
| `here` | `true`: made on the Mac with the records itself | Millryte |
| `sign_off` | Whether that Mac may sign off (D-2) | The approved list, read again for every call |
| `project`, `workspace` | Of the Allele session: the two folder names after `.allele/sessions/` in the agent's folder | The call's `from` |
| `session` | `ALLELE_SESSION_ID`, or else `CLAUDE_CODE_SESSION_ID` | The call's `from` |
| `agent` | `FLOOR_AGENT` as `floor`, and `RULEBOOK_AGENT` as `rulebook`. Each tool reads its own, also when the rulebook hands the object on to the Floor | The call's `from` |
| `lost` | For a call that asks for an inbox: the numbers of earlier calls whose messages never reached this agent ([part 8](#what-was-read-and-never-arrived)). Otherwise empty | Millryte |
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
  taking a review does without a workspace or a session.
- **An agent in Allele is known by `mac` and `workspace` together, and by nothing else.** The `workspace` is the first eight characters of Allele's own session id, and stays for as long as the session does. All four tools use this one
  rule: to know a caller again, to find the session in Allele, and to say who has taken a review. The same project and folder on two Macs are two agents.
- **`session` is for showing it, and for an agent outside Allele**, which has no `workspace` and is known by `mac` and `session`. In Claude Code it is Claude's id, which Allele cannot find, and which changes after `/clear`. An agent
  outside Allele cannot be woken, and its state is "not in Allele", never "ended".
- **Show the Mac** wherever a session is shown, by the newest `mac_name` seen for that `mac`.
- **A session named in an argument is on the caller's Mac.** `review-desk review link --session` stores the caller's `mac` with it.

**Rows from before.** At the first command, tool call or start with an object that has `here:true`, a tool notes that `mac` once, as *the Mac
that rows without a Mac belong to*. It never changes it, so old rows keep the right Mac when the records move. It must do this at
every kind of call, not only at one that needs it.

**On the Mac with the records itself**, from the day its `mac.json` exists, the launcher gives each command the same object, with `here:true`, its own `mac` and
`mac_name`, `sign_off:true`, `call:null` and an empty `lost`. It fills `project`, `workspace`, `session` and `agent` from the folder and the
environment, by the rules above. A server for pages learns the same from the start line, in a field that
older tools ignore: `"mac":{"id":"c01d…","name":"Tower"}`. **A page request without the header** was made on that Mac.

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

1. The key is on the approved list.
2. The line can be read, and what it asks for is on [the fixed list](#7-the-fixed-lists), every argument included. For a page, the request is [one that may be said](#what-a-page-request-may-say).
3. A change on a page that is marked `sign-off` needs a Mac that may sign off.
4. The files are all there and within the limits.
5. **It throws away** any `MILLRYTE_CALLER` or `Millryte-Caller` that came with the call, in any spelling, and builds its own.
6. **In one step, it looks at the key again and notes the number.** The files took their time to arrive, and the Mac may have been removed meanwhile. So its call is either noted or refused.

The joined Mac may refuse earlier, to save a trip and to give a better message. That check does not count.

### What a page request may say

`method`, `path` and `headers` are text from the other Mac. Written into a request as they come, a line break in one of them would begin a second request, which nobody checked and which has no `Millryte-Caller`. So before anything is compared or passed on:

| Part | What is allowed. Anything else is refused as `malformed` |
|---|---|
| `method` | `GET` and `HEAD` in a `page`. `POST`, `PUT`, `PATCH` and `DELETE` in a `call`. In capitals, and no other |
| `path` | One `/` at the start and not two, then only visible ASCII characters: no space, no control character, no line break, no `\` and no `#` |
| A part of the path, between two `/` and before any `?` | Not empty, except after the last `/`. Not `.` or `..`. No encoded `/`, `\`, `.` or control character, in either case of the letters |
| The name of a header | Letters, digits and `-`, at least one |
| The value of a header | Visible ASCII characters, spaces and tabs |
| A body | Only in a `call`. A `page` that announces one is refused |

- **These headers are thrown away and set anew by Millryte**, in any spelling: `Host`, `Origin`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Keep-Alive`, `Upgrade`, `Expect`, `TE`, `Trailer`, every one that begins with `Proxy-`, and
  `Millryte-Caller`. `Content-Length` is the size of the body that really came.
- **Every request has a connection of its own** to the tool, with `Connection: close`. Millryte reads one answer from it and closes it.
- **A `{…}` in the list stands for exactly one part of the path**, compared before anything is decoded. What stands after `?` is not compared, and is passed on.
- The joined Mac holds the headers of an answer to the same two rules before it gives them to the browser.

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

*Test.* With a joined side that checks nothing: a line break and a second request in `method`, in `path`, and in the name and the value of a header, each refused before a byte reaches the tool. An encoded `/` where the list has `{id}`. A `GET` with a body.
Then each command that is left off, an unlisted argument, a page change that is not listed, one marked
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

"Laptop has an older Millryte that Tower cannot work with. Update Millryte on Laptop. Nothing was done."

**A Millryte must speak the version before its newest one**, so two that are one release apart always fit.

**The number rises only when an older reader would do something wrong.** The rest is a small difference and works:

| What is new on one side | What the other does |
|---|---|
| A field in a line | Ignores it. A field that must not be ignored needs a new `link` |
| A kind of exchange, or a word for a refusal or a state | Answers `unknown_kind`, or treats the word as the text beside it says. An unknown `state` is `unknown` |
| A command, argument or agent tool, on the Mac with the records | It works at once, because the joined Mac reads the words by the list that it was sent |
| A command or argument, only on the joined Mac | Refused as not allowed. If the joined Mac's own list has it, the text says to update the Mac with the records |
| The rows in a store | Nothing. Only the Mac with the records opens them |

**The caller object has a `format` of its own.** On the Mac with the records it is made by the launcher and by MCP processes, and one of those can be many releases older than the tool that it starts. So a tool takes **every
format there ever was**, up to its own, and refuses only one that it does not know. What an older format does not say, it takes as missing.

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

**Of a change on a page only this is noted:** Mac, number, tool, the line of the list, time, state, and the `status` of the answer. **No headers, no body, and no SHA-256 of them, in neither direction.** They hold the sign-in cookie, the rulebook's
token and the passphrase, which the tools keep in memory only. On the disk every agent on that Mac could read them, as the same user, and sign off with them. The hash of a short passphrase can be guessed. So the body goes from the link to the tool in
memory, on both Macs, and nothing of it is written to a file, a log or an error message.


- **A number that is known never runs again.** Whatever arrives under it gets the answer that an `ask` would get. If its arguments have another SHA-256, which only a command and an agent tool have, it is refused as `malformed`, because it is another call.
- **Results are kept for 24 hours, numbers for 30 days.** An `ask` for an older one is answered `too_old`.
- **A number that is not known counts as never arrived only if the numbers are whole since it was made.** `calls.db` says from when on it is whole, and the app writes the time into it once a minute while it runs. When the app opens it and
  that time is missing, in the future or more than five minutes ago, it is whole only from now on. That is so for a new one, for one that was put back from a copy, and after a longer pause. An `ask` whose `age` reaches
  back before that gets `unknown`, never `never`, and the number is noted, so that a late arrival is not run.
- **If `calls.db` cannot be opened or written, every call is refused** with `unavailable`, before a tool starts. It is not replaced by an empty one without the user.
- **When the app starts**, whatever is still `started` becomes `unknown`, and `arrived` becomes `never`, because no tool had started. It deletes the folders of calls that nobody can ask for any more, and those without a number.
- Before the app quits, it [ends the waiting calls](#8-commands-that-wait) at once and gives the others five seconds, because macOS kills it 15 seconds after asking, and stopping the tools can take seven. One that has not ended by then is `unknown` at the next start.
- An update that needs the lock waits for running calls, as for any command. A call that arrives meanwhile waits as long as its `start_within` allows, then is refused with `updating`.
- **Numbers and results move together with the records** (D-14), and the new Mac notes at once from when on they are whole. A move starts in this order:
  1. New calls are refused with `moving`.
  2. Calls that wait are ended, as [in part 8](#8-commands-that-wait), and the agent gets 75: "The records are being moved. Start this again in a few minutes."
  3. The others run to their end. If one still runs after five minutes, the move is given up, calls are taken again, and the menu names that command and its Mac.
  4. Only now, with no call `arrived` or `started`, the move begins.

### After a break

The connection can break at any moment. **The joined Mac never sends the call again.** It connects again and asks:

```json
{"ask":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","age":12,"wait":true}}
```

`age` is how many seconds ago the number was made, so that the clocks of the two Macs do not matter. **It counts the time that a Mac sleeps**, so it is taken from `mach_continuous_time`. The usual clock of a
program, Rust's `Instant` too, stands still during sleep, and an `age` that is too small would turn `unknown` into `never`. Who does not know the age sends `null`, and then a number that is not known is `unknown`. With `wait`, the answer to a call that still
runs comes when it has ended. The answer has the form of every other, with one of these states:

| `state` | What happened | What the agent gets |
|---|---|---|
| `ended` | **It ran** | For a page: only that it was done, and the `status`. Otherwise its output and exit code, as if nothing had happened, or that [the output is too large](#the-answer). After 24 hours only that it ran, and its exit code |
| `never` | **It never arrived.** The number is now noted, so that a late arrival is not run either | 75: "The link to Tower broke before the call arrived. Nothing was done. You can run it again." |
| `unknown` | **It started, and its end is not known**, or [the numbers are not whole](#5-call-numbers) since it was made | 76: "… It may have been done. Look before you repeat it", and for a tool with a search, which one |
| `stopped` | It waited, and Millryte ended it ([part 8](#8-commands-that-wait)), with the reason as a text | 75, and that text |
| `running` | It runs. Only without `wait` | |
| `too_old` | Nothing is known | 76 |

```mermaid
stateDiagram-v2
  [*] --> arrived: the check passed
  [*] --> never: asked for, not known, numbers whole
  [*] --> unknown: asked for, not known, numbers not whole
  arrived --> started: lock held
  arrived --> never: the app ended
  started --> ended: the tool ended
  started --> unknown: the app ended first
  started --> stopped: it waited, and Millryte ended it
  never --> [*]
  ended --> [*]
  stopped --> [*]
  unknown --> [*]
```

**If it cannot connect again** within 60 seconds, or within what is left of an agent tool's 45, the joined Mac does not know either. It ends with
76 and "The link to Tower broke. The call may have been done. When the link is back, `millryte call 7f3a…` says what became of it." If
**no byte of the call had left**, it is 69, and nothing was done.

**`millryte call <number>`** asks without `wait`, with `age` as `null`, and gives the answer again, output, files and exit code. It works for this Mac's own calls.

*Test.* Cut the link before the line, inside the files, after `arrived`, while the tool runs, and inside the answer. Kill either app at each of these
places. Then the tool ran once or not at all, and the agent was told which. Sign in, choose a passphrase and unlock the rulebook over the link, also with a break in each, then search `~/.millryte` and the logs of both Macs for the cookie, the token and the passphrase: not there.
Deliver a call late, after its `ask`: it does not run. Let a call run, put an older `calls.db` in place, and ask: `unknown`, not `never`.

## 6. Files

**The Mac with the records never reads or writes a path that the other Mac names** (D-11). It gets names and contents.

**In.** The joined Mac reads the files that the agent named in the arguments that the fixed list marks, or that such a folder holds by the pattern in the list, and no others.
If the JSON that names them cannot be read, only that file is sent, and the tool says what is wrong with it.

- It opens them all and checks the sizes before it sends anything. One that is missing, is no plain file, cannot be read, or makes the call too
  large is refused with 64, and the message has its path as the agent wrote it. Nothing was recorded.
- `-` means standard input, where the list allows it, and for one argument only. A command that does not take it gets an empty one.
- For a command, the Mac with the records writes them into a folder made for this call, with random letters in its name and mode 0700, and puts those paths
  into the tool's words. **A `name` is one or more plain parts with `/` between.** One that is empty, begins with `/`, or has a part
  `.` or `..` or a control character is refused. **Each file has a folder of its own**, and the files of one folder
  argument share one, so two files with the same name do not meet. Two names in one folder that differ only in capitals are refused. The time of the last change is set as sent, because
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

`--json` is allowed for every command of the Floor, the rulebook and Review Desk, before the words or after them. `--db`, `--help`, `-h`, `-V` and the word `help` are never sent, and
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

- **What is taken is one round of a pull request:** repository, number and head commit, or the review's id, which stands for the same. A new round can be taken again.
- **`take` ends with 0 only if this agent holds it now**, whether by this call or an earlier one. If it took it once, and it was released since, and another agent holds it, that is 1, with the name of that agent's Mac. If it was released and is free,
  the call takes it again.
- The agent is compared by [the one rule](#2-who-made-it): `mac` and `workspace`, or `mac` and `session` outside Allele. `release` compares the `mac` only, so any session of the Mac that took a review can release it.
- **In normal mode** there is no object and no Mac to name. Both work by the folder and the session that the tool finds itself, all on this one Mac, and say "another session on this Mac".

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

**`unless:stands`** means that the change is `sign-off` if the JSON in its body has a field `stands` that is not `false`. On Drafting Desk such a message is an answer that stands. The check reads the body for this one word only, and refuses
one that is no JSON object or has the field twice. The reply to a message there is a verdict, accept, change or not now, and so a decision.

```text
free      drafting-desk POST /use
free      drafting-desk POST /api/auth
free      drafting-desk POST /api/projects/{slug}/questions
free      drafting-desk POST /api/sessions/{slug}/messages unless:stands
sign-off  drafting-desk POST /api/sessions/{slug}/messages/{id}/reply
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

free      review-desk POST /use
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
  What the command found meanwhile is kept with the number, and is given out then.
- **When nobody listens any more, the command must end**, because Drafting Desk shows "listening" for as long as it runs. The Mac with the records ends it with SIGTERM

  | When | What the agent gets |
  |---|---|
  | The agent's command was stopped, and the joined Mac sent `stop` | Nothing. It is gone |
  | The joined Mac has not been connected for two minutes | 75, from the joined Mac itself: "Tower could not be reached for two minutes. Start this again when it is back" |
  | The app quits, or the records are being moved | 75, and which of the two |
  | That Mac is removed | 77 |

- **A call that was ended like this is `stopped`**, and not `ended`, so a laptop that wakes up hours later and asks gets 75 and not the code of a signal.
- **Only commands with a `waits:` mark are ever ended.** For any other call `stop` only means that the answer is not wanted now. It runs to its end, and its result is kept.
- They can wait on without a limit of time. An agent tool never waits: `floor_inbox` has no `wait`.

```json
{"stop":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b"}}
```

The answer is `{"stopped":true}`, or `false` when the call goes on.

### What was read and never arrived

Reading an inbox marks the messages as read, and then the answer can be lost for good: the laptop sleeps, or the agent's command was stopped. This is not only so for commands that wait. So the tool can give such messages out again.

| | Which |
|---|---|
| **They mark messages as read** | `floor inbox`, `floor read`, `drafting-desk inbox`, and the agent tools `floor_inbox` and `floor_read` |
| **They ask for an inbox** | The same without the two that read one thread |

1. Whoever gave the answer to the agent says so: the launcher when it has written the whole output without an error, the MCP process when it has written the reply. Not if the output was too large to send. It sends `{"got":{"number":"…"}}` over `calls.sock`, for the calls in the first row only, and the app
   passes it on. The answer is `{"got":true}`. A `got` that cannot be sent is dropped, and those messages come twice.
2. **A call of the first row is lost** if it is `ended`, `stopped` or `unknown`, has no `got`, and `stop` was sent for it or two minutes have gone by since.
3. **Only a call that asks for an inbox carries `lost`**: all lost calls of the same agent to the same tool. The same agent is `mac` and `workspace`, or `mac` and `session` outside Allele, by [the one rule](#2-who-made-it). Without either there is no `lost`.
4. A tool notes the call's number with whatever that call marked as read. When it is asked for an inbox it **first takes back the marks of all calls in `lost`**, also those from another drafting session, and then answers as usual. A number that it does not
   know, or whose marks it has taken back already, changes nothing.
5. **A number leaves `lost` only when a call that carried it was itself got and ended with 0**, or after 24 hours. Until then every inbox call carries it. No other call, such as `floor say`, touches it.

`floor brief` is not among them: it stops notices for what it showed, but leaves the messages in the inbox. In Review Desk a message is marked by its number, after the agent has it, so the same command can simply be given again.

So a message is given out **again rather than never**. The agent can see one twice only if its first answer arrived and the `got` for it did not. The number of a message is the same both times.

*Test.* Break the link for 20 seconds while `drafting-desk inbox --wait` waits, and write on the page in that time: the agent gets the message once. Break it for three
minutes: the page stops showing "listening", and the command ends with 75. A message written in those three minutes comes with the next plain `drafting-desk inbox`, also after `/clear`. The same with `floor inbox --wait` and the agent tool `floor_inbox`. Lose the answer to a `floor inbox`, run `floor say`, then `floor inbox`: the messages come. Lose that answer too: they come with the next one. Two agents outside Allele on one Mac: neither gets
the other's. Kill the command on the joined Mac: the process on the other one is gone within five seconds.

## 9. Notices and session states

A tool wakes a session, or asks how it is, through the Allele on its own Mac. For sessions on other Macs it asks Millryte, **in the same words**.

**Millryte's socket** is `~/.millryte/sessions.sock`, on the Mac with the records. **`~` is the home folder that macOS has for the user, not `HOME`**, and a tool uses it only if it belongs to the user and has mode 0600. Otherwise the
one who asks could choose who answers. It speaks `allele.ext/1`, one line of JSON each way, and
covers the sessions of **all** Macs, its own too. A tool uses it when it has a caller object or `mac` in its start line, and Allele's own
socket otherwise, as today.

| Request | What is added to Allele's own |
|---|---|
| `hello` | Nothing. Millryte answers it itself, with `"granted":["observe","prompt"]` and `"prompt_guards":["unsent_text"]`, because it makes sure of that guard on each Mac before it passes a notice on |
| `sessions_list` | Each session has `mac` and `mac_name`. Beside `sessions` stands `"macs":[{"id","name","reached":true}]`, with every approved Mac |
| `sessions_status` | The request names `mac` |
| `sessions_prompt` | The request names `mac` and `notice`, the notice's own id |
| `prompts_verify` | The request names `mac`. Today's Allele does not know it, and Review Desk then records the weaker basis, as today. **A yes from a Mac that may not sign off counts as the weaker basis too**: what is typed there is no go-ahead of the user |

**These four and nothing else** pass from one Mac to the other. Nothing here starts, interrupts or discards a session. On the way over, the line is:

```json
{"sessions":{"op":"sessions_prompt","session_id":"9f2c1a7b-0000-4000-8000-000000000002","notice":"floor:1684:9f2c1a7b","prompt":"[From the Floor, ...] ..."}}
```

and the answer is Allele's own, unchanged, or an error of the same form with one of three new codes. A tool that does not know a code tries again later.

| Answer | State to show | What to do with a notice |
|---|---|---|
| `prompted` | | Delivered |
| `prompt_delivery_unconfirmed` | | **Counts as delivered.** It may have been typed, so it is never typed again |
| `session_busy` | Working | Try again, from 5 seconds on |
| `session_awaiting_person` | Waiting for the user | Try again when the state has changed |
| `session_not_found` for an id that did not come from Allele | As before | Look in the list again. It proves nothing |
| `not_approved`: that Mac was removed | "Laptop is not joined any more" | Drop it. The post or message stays |
| `session_not_live`, `state` is `suspended` | Suspended | Keep it, and try again when the session runs |
| **That Mac was reached and its list does not have the session**, or its `state` is `archived` or `done` | Ended | **Drop the notice.** The post or message stays |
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
- **To find a session**, take the `mac` and `workspace` stored with it, and look in `sessions_list` for the session of that Mac whose `session_id` begins with the `workspace`. Its `session_id` is what the other requests take. A stored id that
  came from Allele itself, as with `review link --session`, is used as it is.

*Example.* A question is asked on the page of review 7, whose agent is on the laptop. The laptop sleeps, and the page says "Cannot reach Laptop. The question waits." An
hour later the laptop is back, and the agent gets the question between two turns.

*Test.* Every row, with an Allele that answers it. Kill either Millryte before, during and after the prompt: the session gets the notice once, or, for a
kill during it, at most once.

## 10. Normal mode

**On a Mac without `mac.json` nothing changes**, and a test must show it:

- The launcher looks for the file once, and otherwise does what it does today. It gives no tool a `MILLRYTE_CALLER`, and always removes one that it was given.
- A tool looks for the file too, before it opens a store, and goes on when there is none.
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
| Running calls when the app quits | 5 seconds. Bound by the 15 of macOS | DEV-1995 |
| Until the numbers count as not whole | 5 minutes without the app | DEV-1995 |
| Until the launcher gives up on the app on its own Mac | 10 seconds | DEV-1995 |
| Running calls before a move | 5 minutes | DEV-2006 |
| The line of an exchange | 1 MB | DEV-1995 |
| The files of one call, or of one answer | 64 MB together | DEV-1996 |
| The answer to a notice, and the first new try | 60 seconds, 5 seconds | DEV-1997 |

The 45 seconds for an agent tool are not among them. They come from [the MCP process](tool-agreement.md#the-mcp-process).

## Limits

- **Agents run as the user, on every Mac.** An agent on a joined Mac can do there what an agent on the Mac with the records can do with these commands, except sign off. It can
  say a wrong project or session, as today. It cannot say a wrong Mac.
- **A joined Mac that is lost or taken over** can use the lists until it is removed. Removing it holds from the next call on. A call that was already noted runs to its end.
- **What was read on a joined Mac stays there** after it is removed: pages in the browser, outputs in a session, exported files.
- **A tool that is older than this agreement and started by its full path** does not look at `mac.json`. On a joined Mac it would make a new, empty store. The tools in the app do look.
- **A call whose end is not known** has to be looked up by the agent. Only a tool could undo it.
- **A question in Drafting Desk whose reference has a `/` or a `\` in it, or is `.` or `..`,** can be answered on the page of the Mac with the records only. Drafting Desk takes any text as a reference, and [the rule for a path](#what-a-page-request-may-say)
  refuses these from another Mac.
- **If the Mac with the records is off, nothing works** on the joined ones. That is chosen (R-15).
- Results of commands and agent tools are on the disk of the Mac with the records for 24 hours, readable by its user only. Those of pages are never there.
- **A copy of `calls.db` that is less than five minutes old** counts as whole when it is put back. A call made after the copy can then be answered with `never` although it ran.

## Changing this agreement

[What is a small difference](#4-versions) needs no new number: write it here, and change both sides in one release. Anything else raises `link`, here first. The version before
stays spoken, and `oldest` follows one release later. A new command, argument or page change needs its line in [the lists](#7-the-fixed-lists), or its reason
for being left off.
