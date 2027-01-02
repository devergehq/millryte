# The agreement between two Macs

How a Mac without records of its own uses the tools of another Mac, and what the two Millrytes and the four tools say to each
other for that. It adds to [the agreement between the app and its tools](tool-agreement.md), which stays as it is.
This is version **1** of the link.

- **The Mac with the records** has the four stores. **A joined Mac** has none in use, and passes every call on.
- *Must* means a test fails without it. The design says why; `D-` and `R-` numbers point there.
- It is the text that the app and the tools are built from. Not built yet: moving the records (DEV-2006).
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
| [11. Moving the records](#11-moving-the-records) | One line on one Mac decides. Before it every stop leads back, after it every stop leads on |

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
| `"role":"joined"` | Every call goes to the Mac in `records`. With another field beside it, see [part 11](#what-stands-in-macjson) |
| `"role":"stopped"` | [Two Macs have records](#two-macs-have-records). **Every command refuses**, with 75, until the user has chosen one |
| It cannot be read, `format` or `role` is unknown, or `joined` without `records` | **Every command refuses with 78.** It is never taken for normal mode |

Fields that a reader does not know are ignored. `id` is a Mac's public key, and exactly 64 lower-case hexadecimal characters. **Every reader refuses another form**, here, in the caller object and in the
start line. Compare `id` only: a name can change, and two Macs can have the same one. The `id` at the top is this Mac's own and stays the same when its role changes.

**On a joined Mac no command opens a store**, also not when the link is down (R-15). One exception is for tests: with
`MILLRYTE_SAFE_MODE=1` a command runs on this Mac, as in [part 5](tool-agreement.md#5-safe-mode) of the other agreement, where it needs a
store variable that names a copy. A store variable without safe mode is refused with 78, because a joined Mac's own old
records would be the likeliest thing it names.

**The tools refuse it too, and not only the launcher.** Whenever a tool is about to open a store outside safe mode, it looks at `mac.json` in
Millryte's folder. If the Mac is `joined`, its role is any other than `records`, or the file cannot be read, it refuses with 78, or with `isError`, and creates nothing. That also reaches the programs that were already
running when the Mac was joined: an agent's MCP process can be many releases old and knows nothing of this file, but it starts the tool that is in the app now.

**`mac.json` is read again for each command, each request of an agent and each page request**, never kept. **The role changes in one step**, with the update lock held alone, as when a
store changes version: commands wait, the four tools stop, the file is written, `swaps` in the journal goes up by one, and the lock is let go. So no command is halfway through a
store at that moment, and a waiting command ends at its next look with "updated, start me again". This holds for joining, for leaving, and for both Macs in a move.

**On a joined Mac the app runs no page server of the four tools**, because each of them would refuse with 78. It keeps the four ports, answers on them itself, and the menu says whose records are used. It starts the tools again when the role is
`records`, or when there is no `mac.json`. An update counts as healthy there without them.

**A Mac with records joins another one in three steps, in this order:**

1. New calls are refused, those that wait are ended, and the others get five seconds. If one still runs, the role is not changed. Nothing is removed.
2. `mac.json` is written with the role `joined`. **This step alone decides.** On a Mac with a [`moves.json`](#what-stands-in-movesjson) the line `joined` is written there first, and that decides. What a program writes in between goes into the folder with the old records, like the rest. If the join is given up before it, calls are taken again and no answer is lost.
3. All that calls have said is taken out of `calls.db`, because nobody fetches it there. If that does not work, it is tried again until it has, and at every start of the app on a joined Mac. Until then nothing of it is given out.

Joining is refused while a Mac is still joined to this one: an answer that nobody has fetched can hold messages that are marked as read. `calls.db` stays where it is, and **its numbers stay in every case**, also when the Mac leaves the other one again. So no call runs twice.
This is not a [move of the records](#11-moving-the-records), where `calls.db` goes along.

*Test.* Kill the app at each step: at the next start it is a Mac with records that has all its answers, or a joined Mac that removes them.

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
| `{"got":{...}}` | Joined Mac | The agent was given the answer to this call ([part 8](#which-answers-are-confirmed)) |
| `{"list":{}}` | Joined Mac | The [fixed lists](#7-the-fixed-lists) and the agent tools with their descriptions |
| `{"page":{...}}` | Joined Mac | A page or a part of one, to read. No number |
| `{"sign_in":{"tool":"floor"}}` | Joined Mac | A sign-in link, for a click in its menu |
| `{"sessions":{...}}` | Mac with the records | A question or a notice to the other Mac's Allele ([part 9](#9-notices-and-session-states)) |
| `{"move":{...}}` | Either | Moving the records to another Mac ([part 11](#11-moving-the-records)) |

An unknown kind is answered with `{"refused":{"code":"unknown_kind","text":"…"}}`. A line is at most 1 MB, and everything announced
after one at most 64 MB together. A call that is larger is refused. [An answer that is larger](#the-answer) says so.

**A line that is not as agreed is refused as `malformed`:** one that is no JSON, has a field twice, or has a list where an object with named fields belongs.

| Of one Mac | At most | Over it |
|---|---|---|
| Streams at once | 512, and 1,536 of all Macs | `unavailable`: try again later. Calls that run go on |
| Lines of more than 64 KB at once | 8 | `unavailable` |
| One call, once it is read | 4 MB. A line of many small parts takes a hundred times its size | `too_large`, before anything is made of it |
| All calls that run, once they are read | 32 MB | `unavailable` |
| Pages that are being read | 96 | `unavailable` |
| The line of a `page`, or of a `call` of kind `page` | 64 KB. The tools take no more either | `too_large` |
| What a page sends with a change | 4 MB. None of the tools takes more. While it is there it counts to the 32 MB above | `too_large` |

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
| `stdin` | The number of a file in `files` when an argument is `-`, otherwise `null`. Its `name` is `stdin` |
| `start_within` | How many seconds the call may still wait before its tool starts, counted from when the line arrives, or, for a command with files and a change on a page with a body, from when they are all there: what is left of the 45 for an agent tool, of 60 for a command or a change on a page. After that it is refused with `updating` and never runs. So a call cannot start after the agent has given up on it |
| `from` | What the agent's folder and environment say. **A claim**, and there is no field for the Mac. [Its names have to look like names](#the-names-in-from) |
| `files` | What follows the line, in this order: name, size in bytes, and when it was last changed, in Unix seconds |

- **A file stands in `args` by its number in `files`:** `{"file":0}` for a file, `{"files":[1,2]}` for a folder, also for an empty one. Each file is in exactly one argument, or is `stdin`. Anything else is `malformed`. A path
  as text, where the list has a file, is refused with `file`. In the `arguments` of an agent tool it is the same: `"png":{"file":0}`.
- The files can be refused before they have all arrived. So whoever sends them reads the answer also when it cannot write any more.
- For `tool`, `command` is the tool's name, such as `floor_say`, and `arguments` takes the place of `args`: the object that the session sent.
- For `page`, `method`, `path` and `headers` take the place of `command` and `args`, and the body is file 0. Its `name` and `modified` say nothing. Without a body `files` is empty. `from` is not needed and not read: the browser has asked, and no agent.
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

**An answer without its output** is no refusal, because the call ran: it is `ended`, with the exit code and the sizes that there were, and no bytes follow. **An output that is not there must never look like an empty one.**

| Field | Why the output is not there | What the agent reads |
|---|---|---|
| `"too_large":true` | It is more than 64 MB, both outputs together | "This ran on Tower and ended with 0, but its output is too large to send: 70000000 bytes. Do not run it again for that." |
| `"gone":true` | The result is older than 24 hours, or [made room for others](#what-is-kept-of-an-output) | "This ran on Tower and ended with 0, but its output is not kept there any more." |
| `"gone":true,"no_room":true` | There was [no room](#what-is-kept-of-an-output) for it while the call ran, also on a full disk | "This ran on Tower and ended with 0, but Tower had no room to keep its output: 70000000 bytes. Do not run it again for that." |

**`files`** names what an [export](#files-that-come-back) has written, each with `name`, `size` and `modified` as in [the call](#the-call), and their bytes follow in this order. Only a call that said it can take them gets any. The sizes of all bytes behind the line are in the line, so a file is never taken for output.

**`"files_gone":true`** stands in the answer of an export that ended with 0, wherever its files do not come. They are not kept, so only the call itself gets them, on its own stream, and whoever asks later gets the outputs and this word. Two more say why the call itself gets none: `"files_bytes":70000000` that they are too large,
and `"no_export":true` that what the tool wrote is not one folder in its place.

**`folder`** is the path of [the call's folder](#6-files) on the Mac with the records, with every output that is there. It is deleted once this answer was sent, so whoever reads it takes it only for a word in the outputs.

The launcher ends with 74, and not with the call's own code: a script would take that for a success with nothing to say. An agent tool says the same as a result with `isError`. A reader that does not know `no_room` says that the output is not kept
there any more, which is true as well.

**`"confirm":true`** in an answer with its output asks the joined Mac to say that it has arrived, however small it is. [Which answers are confirmed](#which-answers-are-confirmed) says when.

For the state `stopped`, `text` says why Millryte ended the command.

**The joined Mac prints both outputs as they are and ends with the same exit code.** What it says itself goes to standard error, in one
line, and with `--json` also to standard output as `{"error":"…"}`. It uses these codes, which none of the four tools uses for a
command that ran, with 75 and 78 as in the other agreement:

| Code | When | Was anything done? |
|---|---|---|
| 64 | Words that the fixed list cannot read, such as an option without its value. **The one difference in exit codes:** on the Mac with the records the tool itself says so, with 2, or 1 for Review Desk | No |
| 69 | The Mac with the records cannot be reached, or Millryte does not run on this Mac | No |
| 74 | It ran, but [its files could not be written here](#files-that-come-back), and it has to be exported again. Or its output [is not there](#the-answer), and then nothing gets it | Yes |
| 75 | Not now: an update, a move of the records, a call that never arrived, or a waiting command that was ended | No |
| 76 | **The end is not known** | Perhaps. The message says how to look |
| 77 | Not allowed from another Mac, or this Mac is no longer approved | No |
| 78 | The versions don't fit, or `mac.json` cannot be read | No |

A refusal has its reason as a word for programs and as a text for people. The text names Macs by name, and the joined Mac prints it
on one line and without the characters that [a name may not have](#the-names-in-from), because a terminal obeys some of them. The outputs of a tool stay as they are:

```json
{"refused":{"code":"not_allowed","text":"`floor serve` cannot be run from another Mac. Nothing was done."}}
```

| `code` | Exit code |
|---|---|
| `not_allowed`, `not_approved`, `sign_off` | 77 |
| `updating`, `moving` | 75 |
| `file`, `too_large`, `unknown_kind`, `malformed` | 64 |
| `unavailable`: the tool cannot be started there, or the call cannot be noted | 69 |
| `versions`: the program and the app on the joined Mac do not fit together | 78 |
| `other_mac`: from the app on the joined Mac, which [has joined another one](#from-the-agent-to-the-millryte-on-its-own-mac) | 75 or 76 |

An unknown `code` is shown with its text and ends with 77. **A refused call always means that nothing was done**, with [one exception](#5-call-numbers): the number of the call was not read. That text says so. If only the question about a call is refused, that says nothing about the call.

### From the agent to the Millryte on its own Mac

The launcher and the MCP process give their calls to the Millryte on their own Mac, at `~/.millryte/calls.sock`, mode 0600. It is a socket of its own, because `app.sock` takes one short line. **What is said
there is the same as between the Macs:** a connection stands for a stream, and begins with a [`hello`](#4-versions) each way, so that a launcher or an MCP process that is a release older or newer is judged by the same rule. Then
comes one exchange, `call`, `ask`, `stop`, `got` or `list`, with its bytes. The app passes it on and changes nothing in it. **Anything else is refused there**, also a `call` of kind `page`: pages and sign-ins are for the browser and the menu.

1. The launcher reads `mac.json`, then the journal under the shared lock, as [today](tool-agreement.md#the-launcher). While commands must wait on this Mac, it waits, for up to 60 seconds, and ends with 75. **It lets the lock
   go before it sends the call**: no store is opened here, and an update of this Mac must not wait for the other one.
2. It connects. If the app is not there, it tries again for 10 seconds, because the app may just be restarting, and then ends with 69. Nothing was done.
3. If the connection to the app breaks after the call was sent, it connects again and [asks](#after-a-break), as over the link.
4. If the launcher or the MCP process is gone before the call has ended, the app notices that the connection was closed, and sends `stop`.

If the versions do not fit here, the text says to open a new session, because the older one is a program that is still running.

**Everything about a call goes only to the Mac that it was for**: the call itself, also when it is tried again, `ask`, `stop` and `got`. This Mac can join another one while a command runs, and that one would say `never` of a number that it does not know.

- The launcher says beside its `hello` which two Macs it means, by their ids: `{"hello":{…},"between":{"this":"3b6a…","records":"c01d…"}}`. The app answers with `"between":true` beside its own. Nothing of this goes to the other Mac.
- The app compares both ids **in the step that chooses the connection**. If one differs, it opens no stream and refuses with `other_mac`. This Mac's own id counts because the numbers are kept under it: with a new key, the same Mac does not know them.
- The agent then hears that the link broke: with 75 and "Nothing was done" only if the app never had the whole line of the call, and otherwise with 76. After leaving and joining the same Mac with the same key, it gets the true answer.
- **Once the call has gone out, no refusal says that nothing was done**, also if this Mac was removed meanwhile: it is about the question, and the agent hears 76.
- A program that names no Mac is refused with `versions`, and is told to open a new session. An app that does not say `"between":true` is sent nothing.

*Test.* With three Macs: join another one while a command and an agent tool run, with and without leaving first, and before a call is tried again. The other one's `calls.db` has nothing of them. Leave and join the same one, also with a new key.

**An agent's connection** (`millryte mcp`, `floor mcp`, `rulebook mcp`) works on a joined Mac as in [the MCP process](tool-agreement.md#the-mcp-process), with one difference: instead of starting a server for a
request, it sends a call, and the Mac with the records starts that server, by steps 1 to 4 there. The 45 seconds count from when the agent's request arrived, over both Macs together. The order and "passed on once" hold. What
the table above says with an exit code, it says as a result with `isError`.

**`initialize` and `tools/list` are answered from the list** that the Mac with the records sends, and from the kept one while the link is down, so a session never loses its tools over it:

```json
{"list":{"commands":"read  floor search <TEXT>\n","pages":"free      floor POST /use\n","agents":{"floor":{"initialize":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"floor","version":"0.8.0"},"instructions":"…"},"tools":[{"name":"floor_search","description":"…","inputSchema":{"type":"object"}}]}}}}
```

**What is kept counts for its own Mac only.** `~/.millryte/mcp/<tool>.json` has the id of the Mac that said it, `"format":2,"mac":"c01d…"`. After leaving, or with another Mac, it counts as none, and so does what the
tool of this Mac said before joining: that file has no `mac`, and the format 1 that it always had.

**The session gets answers that are made here.** The other Mac can answer, and asks this one for nothing. So only what is named here is taken over, and everything else is left out, also what a later version of the protocol adds:

| Of | What is taken over |
|---|---|
| The answer to a call | Either `result` or `error`, with the session's `id` |
| `result` | `content`, `structuredContent` and `isError`. Of `content` the texts. For any other part a text says that it was left out, and to update Millryte on this Mac |
| `error` | The `message`, [without what a terminal obeys](#the-answer), and the `code` if it is one of JSON-RPC itself: -32700, -32600, -32601, -32602 or -32603. Any other becomes -32603 |
| `initialize` | `instructions`, and the `name` and `version` in `serverInfo` |
| A tool in `tools/list` | `name`, `description` and `inputSchema` |

**An answer to a call that cannot be read** has neither `result` nor `error`, or both, no `content`, an `isError` that is not yes or no, no `message`, or a `resultType` other than `complete`. The agent then hears that the call may have been done. A new
field that a tool needs, or a new kind of content, has to be added here first, in both Macs' Millryte.

`commands` and `pages` are the text of the two lists. `agents` has, for each tool that has a server, its own answer to `initialize`, and the tools of its `tools/list` that `agent-tools.txt` allows. A tool that gave no answer there
is left out, and is then as [there](tool-agreement.md#one-connection-for-all-four).

**`--help`, `-h`, `-V`, the word `help`, and `--version` where the list does not have it**, are answered by the tool on the joined Mac, and so is a command without its second word, such as
`drafting-desk sheet`. They open no store. `review-desk draft show --version 2` is an ordinary argument.

### Pages

What a page exchange may say is in [part 3](#what-a-page-request-may-say). What is kept of a change on a page is in [part 5](#5-call-numbers), and it is less than for a command.

On a joined Mac, Millryte holds the tools' usual ports, on that Mac only, and passes each request on.

- **It checks `Host` and `Origin` itself**, by [the table](tool-agreement.md#1-ports-and-names) and with its own names. On the other side
  `Host` becomes the tool's `address`, and `Origin`, if there was one, too. In answers, that address becomes the one the browser asked.
  So a [custom name](custom-hosts.md) needs to be known on its own Mac only. What else it asks of a request is [below](#what-the-joined-mac-lets-through).
- **`GET` and `HEAD` are `page` exchanges.** They have no number, and their answer has no limit in size or time, so live parts of a page stay open.
- **Everything else is a call**, with a number, of kind `page`. If the answer got lost, the joined Mac [asks](#after-a-break), and the page gets `502` with a text: "This was done. Load the page again", or "It is not known whether this was done. Load the page again and look".
  [What the status says](#a-change-on-a-page) decides which.
  A sign-in whose answer got lost has to be done again, because the cookie is kept nowhere. The browser is never asked to send anything again.
- While the link is down, every request gets `503` and a page that names the Mac and tries again by itself.

```json
{"page":{"tool":"floor","method":"GET","path":"/wall","headers":[["accept","text/html"],["cookie","…"]]}}
{"answer":{"status":200,"headers":[["content-type","text/html"],["set-cookie","…"]],"stdout":412}}
```

The second line is the answer, and the body follows it. `stdout` is its size, or `null` if the tool sends it in chunks, so that only its end shows it. An answer with neither a length nor chunks is refused, but for `HEAD`, `204` and `304`, which have no body: nobody could tell its end from a break. **The Mac with the records finishes the stream only after the whole body.** So the other
one never takes a page that was cut off for a whole one. A refusal comes in place of the answer, never after a part of it.

**An answer to `HEAD`, a `204` and a `304` have no body**, so `stdout` is 0 there and no bytes follow. It is not the size of the page.

| Answer | What the line says | What the browser gets |
|---|---|---|
| To `HEAD`, and the tool gives a `Content-Length` | `"length":412` beside `stdout`: how long the page would be | `Content-Length: 412` |
| To `HEAD`, without one | No `length` | No `Content-Length` |
| `204` and `304`, to `HEAD` too | No `length` | No `Content-Length` |

A Millryte from before this field never sends it, and one that does not know it ignores it. `link` stays 1.

**A page that is given up is let go of at once.** When the browser gives up a page, the joined Mac stops reading the stream. The Mac with the records hears that, also while the tool says nothing, closes its connection to the tool and has room for the next page.
**This is only for reading.** With a change, it does not look whether the browser has left: the tool may still be at work on it.
A Mac that falls asleep, or a link that breaks without a word, says no such thing. **After 15 seconds without a sign of life the connection ends**, and all its pages with it.

*Test.* Open as many pages of a silent tool as one Mac may, and give them up: the next page is answered. Leave in the middle of the answer to a change: the tool can finish it. A tool that says nothing more after half of a page. A Mac that vanishes without a word. `HEAD` with a length, without one and with 0.

#### What the joined Mac lets through

The address in the browser is the same before joining, while joined and after leaving. So the joined Mac decides by its own lists, and never by what the other one says.

**Another website in the user's browser can neither read nor change anything.** Beside `Host` and `Origin`, it looks at the headers with which a browser says where a request comes from:

| Request | Passed on |
|---|---|
| `GET` or `HEAD` with an `Origin` | Only if it is the page's own |
| With `Sec-Fetch-Site` | `same-origin` and `none`. Any other only for a `GET` that opens a page in a tab: `Sec-Fetch-Mode: navigate` with `Sec-Fetch-Dest: document`. That is a link |
| A change | Only with the page's own `Origin`, and never from another site |
| `Sec-Fetch-Dest: serviceworker` | Never. It would stay in the browser at this address after leaving |
| `localhost` or a number in place of the name | `GET` and `HEAD` are led to the tool's address. Anything else gets `403` |

| | On the list. Everything else is left out |
|---|---|
| Headers of a request | `Origin`, `Accept`, `Accept-Language`, `Content-Type`, `X-Rulebook-Unlock`, and of `Cookie` what the next part says |
| Headers of an answer | `Content-Type`, `Content-Security-Policy`, `X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy`, `Retry-After`, `Location` and `Set-Cookie`. Millryte adds `Cache-Control: no-store` and `Cross-Origin-Resource-Policy: same-origin` |

- **`Location` leads to the same tool only**, as a path or with the tool's `address`. An answer that leads anywhere else is not shown.
- **The cookies of the other Mac have a name of their own here**: `millryte-<16 characters>-` before the name that the tool gave. The characters are others with another Mac, and after leaving. Joining the same Mac again without leaving keeps them. Only cookies with that beginning are passed on, without it.
  So a sign-in from before joining never goes to the other Mac, and after leaving no tool here takes that Mac's for its own.
- A cookie is given to the browser only with `HttpOnly`, `SameSite=Strict` and `Path=/`. Beside those it may have `Max-Age`, `Expires` and `Secure`. With anything else, such as `Domain`, it is left out.
  **It ends with the browser**, whatever life it asks for: `Max-Age` and `Expires` are not passed on. One that takes a cookie away still does: a `Max-Age` of zero or less, or without one an `Expires` in an earlier year.
- **Before each stream is written to, `mac.json` is read again**: whether this Mac is joined, and still by the same joining.
- **A Mac can join another one without leaving first**, while its own cannot be reached, but [not while its records move](#the-steps). The four ports then show that one's pages at once. What was under way is not said to it, and a change
  whose answer was still missing gets `unknown`.
- At most 24 pages of one tool are open at once, and 64 of all four. So two tools leave room for the others, and three may not.
- While the other Mac still has to be told of 64 changes that the browser has given up, no further change is sent.

| `Millryte-Says` | For the page's own script, on an answer that Millryte itself gives |
|---|---|
| `unreachable` | Nothing was read. Try again |
| `not_done` | Nothing was done |
| `done` | It was done, and the answer got lost |
| `unknown` | It is not known whether it was done |
| `no_right` | This Mac may not sign off |

*Test.* Each row of the tables. A cookie from before joining, one of the other Mac, and one of an earlier joining. Join and leave while a page is open.

#### A change on a page

```json
{"call":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","kind":"page","tool":"floor","method":"POST","path":"/close","headers":[["content-type","application/json"],["cookie","…"]],"start_within":60,"files":[{"name":"body","size":8,"modified":0}]}}
{"answer":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","state":"ended","status":200,"headers":[["content-type","text/plain"]],"stdout":5}}
```

It is made once, or not at all, as any call. The tool runs already, so what takes the place of its start is the first byte of the request: `started` is on the disk before it.

- **What the page sends and what it is answered is in memory only**, never in a file, a log or a message, and neither is a hash of it. It can hold a passphrase, and an agent there could read a file. `calls.db` has the line of the list and the status.
- So **the answer is given once**. Whoever asks later, or sends the same number again, gets `state` and `status`, without `headers` and `stdout`, and no bytes follow. There is no `exit`.
- **A number that is known gets its answer before anything else is looked at**, the right to sign off and the room too: it can have been made, and a refusal says that nothing was done.
- Its body has 2 minutes for all of it, and 30 seconds from one byte to the next. After 2 minutes it is refused as `unavailable`, also while the rest is still on its way: one that sends a byte now and then would hold room there.
- A `stop` keeps one that has not started from starting. One that its tool has goes to its end.
- A tool that has not answered after 2 minutes: `unknown`. The same for an answer that [breaks a rule](#what-a-page-request-may-say): the tool can have made the change by then, whatever status it gives.

If the answer got lost, the `status` says what became of it:

| `status` | What the page is told |
|---|---|
| 200 to 299 | It was done |
| 401, 403, 413, 415 | It was refused, and nothing was done. **A tool may give these only before it touches the record.** It may have noted the name of the calling Mac by then, which is no change that anybody asked for |
| Any other, `400` and `409` too | It is not known whether this was done |

*Test.* Kill the app at each step, and count how often the tool has made the change: once at most, and not again after the same number was sent again. A tool that writes and then answers `400`. Look for a word from the request and from the answer in every file.

**Signing in from the menu.** The joined Mac sends `{"sign_in":{"tool":"floor"}}`. The other one gets a link from its tool as in
[part 7](tool-agreement.md#7-the-sign-in-link) and answers `{"sign_in":{"fragment":"sign-in=…"}}`: only what stands after `#`. The joined
Mac's app puts it behind its own address and opens it. It never shows it, logs it or gives it to a command.

| Tool | The fragment |
|---|---|
| Drafting Desk | `auth=` |
| Review Desk, the Floor | `sign-in=` |
| Rulebook, while it has no passphrase | `setup=`, only for a Mac that may sign off |

- After the `=` stand 1 to 128 of `A-Z a-z 0-9 _ -`. **Both Macs hold it against this list**, and the joined one opens nothing else.
- `"fragment":null` says that there is nothing to sign in with: the rulebook has a passphrase, or that Mac may not sign off. For the
  second, **the rulebook is not asked**, because a new set-up link ends the one before. The plain page opens, and nothing is wrong.
- Anything else, and no answer within 10 seconds of the click: the plain page opens, and the menu says that it was opened without signing
  in. If this Mac has left the other one meanwhile, or joined another, the menu says nothing: the page is not that Mac's any more. It is never asked again by itself. A sign-in that got lost ends in its tool after a minute.
- Whether that Mac is still approved, and for `setup` may still sign off, is looked at before the tool is asked and again directly before
  the answer goes out.
- **A second click joins the first while that one's question is open**: one question, and one page. Two could arrive in the other order. A click after
  the question has ended, or failed, always asks anew.
- At most one question for each tool and Mac is open. If a newer one comes all the same, it ends the older, and a tool is asked once a second at most for each Mac.
- **What a sign-in lets a page do:** the changes that this tool's page offers a person who is signed in, and only as far as
  [the list](#7-the-fixed-lists) lets that Mac make them. **Signing off is a right of its own**, which a sign-in does not give.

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
| `sign_off` | Whether that Mac may sign off (D-2). For a command or an agent tool: at the moment just before it starts | The approved list, read again for every call, and again if it had to wait |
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

**Which Mac it stores**, the same for a page server that has or does not have `mac` in its start line:

| What a tool finds | What it stores as the Mac |
|---|---|
| The object | What the object says, and nothing else. `mac.json` never fills a field that is `null` |
| No variable, and `mac.json` has the role `records` | `id` and `name` from the top of `mac.json`, with `here` true. Project, workspace, session and agent come from the folder and the environment |
| No variable and no `mac.json`, or safe mode | No Mac, as today |
| No variable, and the role is `joined`, or `mac.json` cannot be read | It refuses |

An agent's MCP process that is older than the link starts the new tool without the object, and a tool can be started by its full path. A row without a Mac would belong to [the wrong one](#rows-from-before) after a move. It gives no right.

**`here` is `true` exactly when `mac` is the `id` in `mac.json`**, with the role `records` and outside safe mode. A tool refuses an object that says otherwise, both ways, as one that cannot be read. In safe mode all are taken.

*Test.* The four pairs of `here` and `mac`. After each refusal the store is unchanged, or was not made.

- **`null` is an honest answer.** A person in a plain terminal has no project and no session. What needs one refuses and says what is missing, as
  taking a review does without a workspace or a session.
- **An agent in Allele is known by `mac` and `workspace` together, and by nothing else.** The `workspace` is the first eight characters of Allele's own session id, and stays for as long as the session does. All four tools use this one
  rule: to know a caller again, to find the session in Allele, and to say who has taken a review. The same project and folder on two Macs are two agents.
- **`session` is for showing it, and for an agent outside Allele**, which has no `workspace` and is known by `mac` and `session`. In Claude Code it is Claude's id, which Allele cannot find, and which changes after `/clear`. An agent
  outside Allele cannot be woken, and its state is "not in Allele", never "ended".
- **Show the Mac** wherever a session is shown, by the newest `mac_name` seen for that `mac`. A tool keeps it in its store, so old rows show the last name of a Mac that is switched off or was removed. For the Mac with the records itself, the
  name in `mac.json` is the newest. The one in the start line counts only in safe mode, where `mac.json` is not read. The name that a Mac has in Millryte's list of sessions does not count here.
- **A session named in an argument is on the caller's Mac.** `review-desk review link --session` stores the caller's `mac` with it.

### Rows from before

Every tool notes once, **in its own store**, *the Mac that rows without a Mac belong to*: its `id` and its name. So old rows keep the right Mac when the records move.

1. It notes it at the first command, tool call or start with `here` true, and at every kind of call, not only at one that needs it. Nothing changes it: after a move from A to B and one to C it is still A.
2. **A page server with `mac` in its start line notes it before it answers `/health` for the first time.** One that was started with `"changes":false` notes it when the app switches changes on, because its store may still be put back.
3. `/health` has the field `old_rows_mac`: the noted `id`, or `null`. It is there when `mac.json` has the role `records`, or when `mac` is in the start line. A tool shows it only once it follows all of this part.
4. **A move starts only when all four tools are healthy and each shows an `old_rows_mac` that is an `id`.** This is looked at before new calls are refused. If not, the menu names the tool, and nothing has changed.
5. **The new Mac takes over only if each tool shows the same `old_rows_mac` there**, checked together with the counts. For this check it starts each tool in safe mode, with `"changes":false` and with `mac` in the start line, and only ever on the copy, by a
   path that is given to it. The copy is the same afterwards. A tool whose store version differs from that of the copy is not started, because it would upgrade it. Then the move stops and says so.

A Mac that is wiped and joined again has a new key, and is another Mac. A copy of a store from before the note, put back by hand after a move, gets the Mac that it is on then.

*Test.* Make rows without a Mac, give the Mac the role `records`, start and stop the tool without using it, and open the store as B and then as C: the rows show A each time. With a tool that shows `null`, and with one without the field, no move starts. The check of a copy
changes none of its files and does not open the usual store.

### On the Mac with the records

**On the Mac with the records itself**, from the day its `mac.json` exists, the launcher gives each command the same object, with `here:true`, its own `mac` and
`mac_name`, `sign_off:true`, `call:null` and an empty `lost`. It fills `project`, `workspace`, `session` and `agent` from the folder and the
environment, by the rules above. A server for pages learns the same from the start line, in a field that
older tools ignore: `"mac":{"id":"c01d…","name":"Tower"}`. **A page request without the header** was made on that Mac.

**The id in the start line has to be the one in `mac.json`**, with the role `records` and outside safe mode:

| Who | What it does |
|---|---|
| A tool at its start | Refuses another id with 78, before it opens the store |
| A page server that finds another id in `mac.json` later | Answers every request with `503`, `/health` too, and writes nothing. So the app starts it again, with the right id |
| The app | Reads `mac.json` anew for each start line and before each notice, and keeps no id from earlier. While a role changes it starts no tool |

*Test.* Another id at the start: 78, and the store is unchanged or was not made. Change the `id` under a running server: `503`. Change it while the app runs and stop a tool: the next start line has the new one.

**A tool that starts another tool**, as `rulebook propose --from-post` starts the Floor, passes the variable on with the lock. The launcher removes
a `MILLRYTE_CALLER` that it was given, and makes its own, **except when the update lock was handed on**, which it checks by the open file. The app
removes the variable from everything it starts before it sets its own.

*Example.* An agent on the laptop runs `rulebook applied R4 --on "PR 12" --note "…"`. The rulebook shows "bakery/9f2c1a7b on Laptop".

*Test.* In each tool: the table above, row by row, and the same two folder names from two Macs. A call whose `from` has a field `mac`, or
a page request that arrives with the header: the Mac shown is that of the key.

### The names in `from`

They are shown in terminals and on pages, and Allele's session is found by how its id begins. So the check refuses a call as `malformed` when one of them cannot be such a name:

| Field | Has to be |
|---|---|
| `workspace` | 8 to 64 letters, digits and `-`, beginning with a letter or digit |
| `project` | No `/`, not `.` or `..` |
| `session` | No `/`. A store may put one between the Mac and the session. A tool that does refuses it itself, too |
| Every one | At most 255 bytes, no control characters, none that turn the direction of the text round, and none that are not seen at all, such as U+00AD, U+061C, U+200B, U+2060 and U+FEFF. U+200C and U+200D are allowed: Persian names and many emoji have them |

`null` is allowed, and an empty name counts as `null`. The refusal names the field and the rule, and does not repeat the name. The names for the Floor and the rulebook may have a `/`, as in `bakery/9f2c1a7b`.

## 3. The one check

**One function in Millryte, on the Mac with the records, decides about everything that comes over the link** (D-8). It gets the key of the
connection, the kind of the exchange, and what is asked for. Nothing starts a tool or passes on a page request for another Mac except
with what it returns: the finished words and the finished caller object.

In this order, and each only if the one before passed:

1. The key is on the approved list.
2. The line can be read, [the names in `from`](#the-names-in-from) can be such names, and what it asks for is on [the fixed list](#7-the-fixed-lists), every argument included. For a page, the request is [one that may be said](#what-a-page-request-may-say).
3. A change on a page that is marked `sign-off` needs a Mac that may sign off.
4. The files fit the arguments and are within the limits, there is room for them, and they are all there. Not one byte of them is read before everything above has passed.
5. **It throws away** any `MILLRYTE_CALLER` or `Millryte-Caller` that came with the call, in any spelling, and builds its own.
6. **In one step, it looks at the key again and notes the number.** The files took their time to arrive, and the Mac may have been removed meanwhile. So its call is either noted or refused.

The joined Mac looks at its own copy of the list first, to save a trip and to give a better message. That check does not count: the list of the Mac with the records decides.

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

- **These headers are thrown away and set anew by Millryte**, in any spelling: `Host`, `Origin`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Keep-Alive`, `Upgrade`, `Expect`, `TE`, `Trailer`, and every one that
  begins with `Proxy-` or `Millryte-`. Of the last kind there are `Millryte-Caller` and `Millryte-Says`, and a later version can have more. `Content-Length` is the size of the body that really came.
- **Every request has a connection of its own** to the tool, with `Connection: close`. Millryte reads one answer from it and closes it.
- **A `{…}` in the list stands for exactly one part of the path**, compared before anything is decoded. What stands after `?` is not compared, and is passed on.
- **`unless:<field>`** makes a change a sign-off if its body has this field with anything but `false`. A body that is not one JSON object, or that has the field twice, is refused: the tool could read it in another way.
- **A sign-off needs a Mac that may sign off** when its number is noted, and again directly before the first byte goes to the tool. That is one step with the look whether the Mac is still approved. Taken away in between, it is refused with `sign_off`, and an `ask` for it says `never`. The tool hears nothing of it. In that same step, `Millryte-Caller` is made anew for every change, so a free message that had to wait carries the name and the right of this moment.
- **The headers of an answer are held to the same two rules**, on the Mac with the records and again on the joined one, before the browser gets them. The same ones are thrown away, and an answer that breaks a rule is refused as a whole.
- A tool is asked only while Millryte itself knows that it runs. At any other time its port could be another program's, and a request can hold a sign-in.

**The object can only take rights away.** A tool must hold to this:

- **`sign_off:true` gives nothing that an agent on the Mac with the records could not do.** A page change still needs that page's own sign-in, and the rulebook its passphrase. No command and no agent
  tool signs off, whatever the object says. To a command it is the right of the moment just before it starts, which can be some milliseconds old. Only a
  change on a page is looked at in one step with its start. Only posting a review acts on it at all, by `review-desk post` or by the tool `review_post`.
  Without the right, a review of the user's own pull request does not go out without an approval. And the command chooses by it whether a go-ahead gets
  the weaker label. Neither ever approves anything.
- **`here:false` with `sign_off` false or missing refuses** every page change that is marked `sign-off`, with `403` and a text that says where
  the right is switched on. The tool refuses this too, not only Millryte. The page shows the same instead of its button.

**What the tools cannot tell.** A program on the Mac with the records can send a page request straight to a tool's port, with a
`Millryte-Caller` of its own, or start a tool by its full path with a `MILLRYTE_CALLER` of its own. The tool cannot see that Millryte did not
make it. This is so, and it is acceptable:

| Such a program could | Is that more than it can do without? |
|---|---|
| Leave the header out | No. It is then a program on this Mac, as today, and every change needs the sign-in |
| Say `sign_off:true` | No. It gives nothing that a program on this Mac could not do |
| Say that it is another Mac | It can put that Mac's name on what it writes, and do what only the owner may: release a review that this Mac took. Today it can write under another session's name in the same way, by its folder or `FLOOR_AGENT` |

A secret from Millryte at a tool's start would close it for the header only. Every agent runs as the user, so it could read or
borrow what a command is given. **So the name of a Mac prevents mix-ups between programs that follow the agreement.** What protects the user's
decisions is the sign-in and the passphrase. Over the link it is different: there the Mac is proved by its key.

**Only the user gives the right to sign off**, in the menu of the Mac with the records, for one approval of one Mac. No command, no request to the app, no line over the link and no
page changes it. Taken away, it is gone for everything that the tool has not got yet. A change that the tool already has runs to its end, and counts.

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
| A command, argument or agent tool, on the Mac with the records | It works at once, because the joined Mac reads the words by the list that it was sent. For [what happens on the joined Mac itself](#the-joined-macs-own-list), its own list counts |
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
| The check has passed | `arrived`: Mac, number, tool, command, time, the name of its folder, and a SHA-256 of the arguments with the names, times and contents of the files. **Never the arguments themselves**, which can hold what the user typed |
| The update lock is held, just before the tool starts | `started` |
| The tool runs | [Each full piece of its outputs](#what-is-kept-of-an-output). Nothing waits for these |
| The tool has ended | `ended`, with exit code, and the rest of both outputs |

**Of a change on a page only this is noted:** Mac, number, tool, the line of the list, time, state, and the `status` of the answer. **No headers, no body, and no SHA-256 of them, in neither direction.** They hold the sign-in cookie, the rulebook's
token and the passphrase, which the tools keep in memory only. On the disk every agent on that Mac could read them, as the same user, and sign off with them. The hash of a short passphrase can be guessed. So the body goes from the link to the tool in
memory, on both Macs, and nothing of it is written to a file, a log or an error message.

- **A number that is known never runs again.** Whatever arrives under it gets the answer that an `ask` would get. If its arguments have another SHA-256, which only a command and an agent tool have, it is refused as `malformed`, because it is another call.
- **A number that is known is answered before anything else is refused**, for every kind of call: what is not on the list, too large, without room, or with files that did not arrive. So nobody hears that nothing was done when it was. Only three refusals come first: the Mac is not approved, the line was not read to its end, or it has no number that can be read, for example because it has two. A line that is too long never ran. But one that is refused because too many long ones of that Mac are there can have run before: the text says that this call was not taken now, and that `millryte call <number>` says what became of it.
- **Results are kept for 24 hours, numbers for 30 days.** An `ask` for an older one is answered `too_old`.
- **A number that is not known counts as never arrived only if the numbers are whole since it was made.** `calls.db` says from when on it is whole, and the app writes the time into it once a minute while it runs. When the app opens it and
  that time is missing, in the future or more than five minutes ago, it is whole only from now on. That is so for a new one, for one that was put back from a copy, and after a longer pause. An `ask` whose `age` reaches
  back before that gets `unknown`, never `never`, and the number is noted, so that a late arrival is not run.
- **If `calls.db` cannot be opened or written, every call is refused** with `unavailable`, before a tool starts. It is not replaced by an empty one without the user.
- **When the app starts**, whatever is still `started` becomes `unknown`, and `arrived` becomes `never`, because no tool had started. It deletes the folders of calls that nobody can ask for any more, and those without a number.
- Before the app quits, it takes no new calls, [ends the waiting ones](#8-commands-that-wait) at once and gives the others five seconds. Then their answers go out, and only then the connections close. The five seconds are few, because macOS kills it 15 seconds after asking, and stopping the tools can take seven. One that has not ended by then is `unknown` at the next start.
- An update that needs the lock waits for running calls, as for any command. A call that arrives meanwhile waits as long as its `start_within` allows, then is refused with `updating`.
- **Numbers and results move together with the records** (D-14), and the new Mac notes at once from when on they are whole. A move starts in this order:
  1. New calls are refused with `moving`.
  2. Calls that wait are ended, as [in part 8](#8-commands-that-wait), and the agent gets 75: "The records are being moved. Start this again in a few minutes."
  3. The others run to their end. If one still runs after five minutes, the move is given up, calls are taken again, and the menu names that command and its Mac.
  4. Only now, with no call `arrived` or `started`, the move begins, as in [part 11](#the-steps).

### What is kept of an output

**What a call says goes to `calls.db` in pieces of 64 KB while it runs**, an agent tool's answer too, so that no output is ever in memory as a whole. A piece is given out only once the call has `ended` and its output is kept. The pieces of any other call are taken out at once, and those that
a killed app left right after the next start. **They always go in small steps**, because in one the log beside the store would need as much room as all that goes. Calls are taken meanwhile.

| What | For one Mac | In all |
|---|---|---|
| Commands that wait, at once | 200 | 600 |
| Other calls, at once | 50 | 150 |
| Outputs that are kept, those of running calls included | 512 MB | 2 GB |
| Numbers that were asked for or stopped and never had a call | 10,000. For more, the answer is `unknown` and nothing is written | |

- **When there is no more room, answers that were confirmed with `got` go first**, the oldest first. They are then `gone`. If that is not enough, the command that goes over loses its output and runs on: [`no_room`](#the-answer).
- **100 MB of the disk stay free.** With less than that left, a command that says 64 KB or more loses its output, as [`no_room`](#the-answer), and runs on. What it had said so far can only be taken out while there is still room to do it.
- **A large output never costs another call its small one.** What is written only at the end, less than 64 KB of each output, is kept over the limit, too. That is at most 32 MB more for one Mac. Otherwise an `inbox` could lose messages that are marked as read by then.
- **From half of that room on, every answer asks to be confirmed**: once those that nobody has confirmed take 256 MB for this Mac, or 1 GB for all together. So small answers that arrive cannot fill it either, however many there are.
- **An answer that nobody has confirmed stays for its 24 hours.** If one Mac has 512 MB of only such ones, its next call is refused before its tool starts: `unavailable`, with the reason. A `got` makes room at once. If all together have 2 GB, only a Mac with more than its share
  is refused.
- **When the end of a call cannot be written down**, whoever asks hears of it all the same, with its exit code and as [`no_room`](#the-answer). It is tried again each minute and before each new call. So messages that such an `inbox` marked as read are given out again without a new start of the app.
  If it cannot be written down that a call was given up before it ran, the answer is `unknown` and not `never`: after a crash the store could not show that nothing was done.
- Over any limit for calls or outputs a call is refused before its number is noted, so nothing was done. A number that is known gets its answer all the same, also while the app closes.
- **What was taken out is in no file any more** within a minute, the log beside the store included.

*Test.* One command takes all the room while an `inbox` gets a message: the message arrives. Kill the app while a command speaks: nothing of it is in a file after the next start. Fill the disk while a command speaks: it is said to have run, and the app goes on.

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
| `ended` | **It ran** | For a page: only that it was done, and the `status`. Otherwise its output and exit code, as if nothing had happened, or [why the output is not there](#the-answer) |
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

**`millryte call <number>`** asks without `wait`, with `age` as `null`, and gives the answer again, output and exit code. It works for this Mac's own calls. It asks the Mac that is joined now, and never says that nothing was done because that one does not know the number.

*Test.* Cut the link before the line, inside the files, after `arrived`, while the tool runs, and inside the answer. Kill either app at each of these
places. Then the tool ran once or not at all, and the agent was told which. Sign in, choose a passphrase and unlock the rulebook over the link, also with a break in each, then search `~/.millryte` and the logs of both Macs for the cookie, the token and the passphrase: not there.
Deliver a call late, after its `ask`: it does not run. Let a call run, put an older `calls.db` in place, and ask: `unknown`, not `never`.

## 6. Files

**The Mac with the records never reads or writes a path that the other Mac names** (D-11). It gets names and contents.

**In.** The joined Mac reads the files that the agent named in the arguments that the fixed list marks, or that such a folder holds by the pattern in the list, and no others.
**What leaves a Mac, and what is written on it, is decided by that Mac alone:** it opens or writes a file only where the list built into its own app marks that argument of that command, with the same pattern, and never because the other Mac's list says so. If that list wants more, the command is refused with 77
before anything is opened, and the message says to update Millryte on this Mac. The same holds for the pictures of an agent tool, and for the place where a command writes a folder.
If the JSON that names them cannot be read, only that file is sent, and the tool says what is wrong with it.

- It opens them all and checks the sizes before it sends anything. One that is missing, is no plain file, cannot be read, or makes the call too
  large is refused with 64, and the message has its path as the agent wrote it. Nothing was recorded.
- `-` means standard input, where the list allows it, and for one argument only. A command that does not take it gets an empty one.
- **A file named by a command is opened by the command's own process**, with the rights of the agent that started it, also in a sandbox. That process never asks the app or the agent's connection to open one, and the app takes contents only, never a path.
- **An agent tool may send pictures only** (`figures[].png` of `drafting_add`). The agent's connection reads them, and it runs outside the sandbox that the agent's commands may have. So an agent can have a PNG sent that its commands may not read, and the places are limited: the joined Mac reads one only from the folder that the session works in, a temporary folder, or the home folder without `~/Library` and without what lies below a folder whose name begins with a dot. It has to be a PNG
  by its content, of at most 8 MiB. What is behind its end does not matter. The real path counts, after all links. To see whether it is a PNG, a plain file in these places is read, and only a PNG is sent. The open file is asked again where it is, and the bytes that were checked are the bytes that are sent. Drafting Desk has the same rule for its own Mac, and both are tested with the same cases. Where they differ, the stricter one is right.
- **Contents go straight to the disk**: 64 MB for a call, and 512 MB for all calls of one Mac together. A call that finds too little room is refused, and the message says so. At least 100 MB stay free on the disk, and what was promised to other calls that are still arriving, of every Mac, counts as used. At most 1,000 files go with one call.
- **Folders are limited, too**: a `name` has at most 1,024 bytes and 16 parts, the files of a call are in at most 2,000 folders, and those of all calls of one Mac together in at most 10,000. This is looked at before anything is made.
- **The files may take as long as they need, but not stand still.** If nothing arrives for 30 seconds, or they are not all there after 15 minutes, the call is refused with `updating`. So 64 MB arrive over a link of 0.6 Mbit/s, and a Mac that sends one byte now and then does not hold room for ever.
  For an agent tool they have to be there within its `start_within`, because the agent gives up then. The refusal comes by that time, also if the link stands still, and names the way in the shell: `drafting-desk figure add`. The tool was not started, so nothing of the call was added.
- **What an app that was killed left behind** is deleted at the next start and once a minute after it, but for the folder of a tool that still runs. Only folders with such random names in `~/.millryte/calls` are deleted, and never by a path that came from the other Mac.
- The Mac with the records writes them into a folder made for this call, with random letters in its name and mode 0700, and puts those paths
  into the tool's words, or into the arguments of the agent tool. **A `name` is one or more plain parts with `/` between.** One that is empty, begins with `/`, or has a part
  `.` or `..` or a control character is refused. **Each argument has a folder of its own**, named after its place in `args`, or for an agent tool after its place among the files that `arguments` names, and the files of one folder
  argument share it, so two files with the same name do not meet. Two names in one folder that differ only in capitals are refused. The time of the last change is set as sent, because
  `drafting-desk linear refresh` takes it for the time of fetching.
- The folder is the tool's working folder too, for an agent tool as well, and is empty except for these. `HOME` is the user's home folder on that Mac, so the tool, `git` and `gh` find what is theirs. **No tool may use its working folder for anything else** when `here` is `false`.
- **When the tool has ended and its answer was sent, or could not be, what came in is deleted.** A tool that needs a file later makes a copy beside its store, so that it moves with the records. Review Desk does this for
  evidence, whole, before the row is written. Drafting Desk already keeps its pictures in its store.

### Files that come back

**Out.** Two commands and one agent tool write a folder: `drafting-desk export`, `drafting-desk project export` and `drafting_export`. The tool writes it into the call's folder, and the joined Mac gets the files and writes them where the agent said.

**Whether and where a file is written on the joined Mac is decided by that Mac's own list and by what the user named, never by the other Mac.** It knows the place, `docs/desk/*` or `docs/solution/*` below `--repo`, from the list built into its own app. The folder in that place has the name of the session or project that the
user named, exactly as in the call. If the files are in one with another name, they are no export, and nothing is written. From the other Mac comes only what is in the folder. If the other Mac's list has another mark for `--repo`, it is the refusal with 77 as for files that go out.

**The call says that files may come back**, in the place of the path:

```json
"args":[["--session","bread"],["--repo",{"out":true}]]
"arguments":{"session":"bread","repo":{"out":true}}
```

- **Only the launcher and the agent's connection say this**, each for a path that it has looked at. If an agent itself passes an object with `out` to any tool, its connection refuses that before anything is sent.
- **The path that the user named stays on the joined Mac.** It is in no message, no log and no refusal on the other one.
- A path as a text, or nothing at all, comes from a program that cannot take files yet. It is refused with `file` before its number is noted and before the tool starts, because Drafting Desk would note an export that nobody gets. The text says to update Millryte on that Mac. **A number that is known gets
  its own first answer before that**, as with every refusal. Any other value is refused like a wrong argument.
- `link` stays 1. That number is between the two apps, and the program that writes the files can be older than its app.

**On the Mac with the records:**

- It puts a folder of the call in the place of `{"out":true}`: `<place in args>`, or for an agent tool the first number behind those of its files.
- 64 MB are set aside **before the tool starts**, in the same step as for files that come in, so an export never fails for room after Drafting Desk has noted it. So at most 8 exports of one Mac run at once, and the ninth is refused with `unavailable`.
- When the tool has ended with 0, exactly one folder may be in its place, with nothing beside it: plain files only and no link, at most 1,000 files in 2,000 folders and 64 MB. Their names follow the rule for a `name`, begin with that one folder, have no part that begins with a dot, and no two differ only in capitals. They consist of the letters `a` to `z`, also as capitals, digits, `-`, `_` and `.`: Drafting Desk makes no others, and no disk leaves one of these out.
- If the tool ended with another code, or an agent tool answered with an error, its outputs come as ever, and no files.
- **Files that come back are not kept.** They are deleted once this answer was sent, or could not be.

**On the joined Mac:**

- `--repo` is always filled in, with the agent's folder if it was left out, and must be a folder there, before the call is sent. Given twice, it is refused.
- **For `drafting_export`** the path must be a full one and the root of a git repository, and neither `docs`, nor `docs/desk`, nor the session's folder in it may be a link. Drafting Desk leaves out its check for `.git` when `here` is `false`, so the connection makes it: before it sends, and again directly before the exchange. It runs outside the
  sandbox that the agent may have. A command has the rights of whoever typed it, and follows links as it does without another Mac.
- The names and the limits are looked at here again. What is in the files is not: the user trusts the Mac with the records with that.
- It writes a new folder beside the old one, `.<name>.millryte-<process>-<number>`, and exchanges both in one step. At every moment the old one is there or the new one, and each is whole. What one that was killed has left there is deleted by the next export. Each export has a number of its own, so nothing that is left is in its way. If a part of an older one cannot be deleted, the export counts all the same, and one line says where the rest is: on standard error, or as a last text in the answer of the agent tool. A disk that cannot exchange two folders in one step gets the first export, and for the next one the
  message says to move the old one away first, or to rename it. It never says to delete it: something of the user's can be in it.
- **It writes first, then gives the outputs, and then says `got`.** If it cannot write, or the files did not arrive, the old folder stays and nothing goes to standard output, because the tool's own words there say that the export is written. The command ends with 74, without a `got`. The message says that Drafting Desk shows the session as exported although the files are not there, and that
  exporting again settles it. `project export` notes nothing there, and then only the last part is said.
- After a break, `millryte call <number>` shows the outputs, says that the files are not kept, and ends with 74. Millryte never repeats an export by itself (D-14).
- `verify` runs on the joined Mac, as a command and as an argument of `drafting_export`: the Drafting Desk there answers, and nothing is sent. It opens no store for that.

*Test.* Each of the three, with `dir` in a plain and a JSON output. Cut the link before and inside the files, fill the disk, take the right to write away: 74, no `got`, and the old folder is whole. Plant a link after the first look: nothing is written through it. Send a known number again with a path as a text: its first answer, and no second run.

### Paths in outputs

**In outputs**, the joined Mac replaces the path of the call's folder with the path that the agent gave. The answer has it as `"folder"`. In an output that is JSON the path is written as JSON has it. A path in the folder that belongs to no argument becomes one in the agent's own folder. In the answer of an agent tool this is done in each text by itself.

*Example.* `review-desk evidence put --review 7 --file run/evidence.json` on the laptop. `--dir` was left out, so it is `run`. The joined Mac reads the JSON and
finds `shots/login.png` in it, sends both files, and Review Desk shows the picture. Any other file in `run` stays where it is.

*Test.* A missing file, one that is too large, a link that leads out of the folder, and a name with `..`: refused, nothing recorded, and named. A path in
an argument that is not marked is passed on as text and never opened.

## 7. The fixed lists

Three lists say what may come from a joined Mac. **What is not on them is refused** (R-14). The Mac with the records decides by its own. A joined Mac
asks for them with `{"list":{}}` after each hello, and keeps them. They change only with a new app there, and that ends the connection.

| List | Where it is |
|---|---|
| Commands and their arguments | `Contents/Resources/mac-commands.txt`, which is [`resources/mac-commands.txt`](../resources/mac-commands.txt) here |
| Agent tools and their arguments | `agent-tools.txt`, [as it is](tool-agreement.md#one-connection-for-all-four), all of it |
| Changes on pages | `mac-commands.txt`, below the commands |

The lists are files of their own. **`resources/millryte.json` gets no new field:** the app of the last release refuses a table with a
field that it does not know, and could then not install the update.

**No Millryte is given out with a tool that has lines in the first or third list and does not follow [part 2](#2-who-made-it).** An older one would take the
folder of the call for the agent's. [The test with the real tools](app.md#the-real-tools-in-an-update), before each release, checks it: each of them must refuse a `MILLRYTE_CALLER` that cannot be read.

### The joined Mac's own list

**What a joined Mac opens, writes, starts or asks its user is decided by the list and the code of its own app**, and so is what it says about repeating a command. The list of the other Mac says only what can be sent there. The text of a refusal is the other Mac's, [without what a terminal obeys](#the-answer).

| | By the own list |
|---|---|
| The tool on this Mac is started | Only if the own list says so: a command with `here`, help, or a command without its second word. If only the other list says it, the command is sent or refused, as the own list has it |
| `read`, for the text after a call whose end is not known | Counts if both lists read the words to the same command and arguments. Otherwise the text says to look before repeating it |
| `waits:` | The same. Otherwise the command is one that does not wait: the text after a break says that it may have been done |

So a command or an argument that only the other Mac knows works, and gets the careful texts until this Mac is updated.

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
| `--repo=>docs/desk/*` | A folder to write to. What may come out is one folder in this place. It is sent as [`{"out":true}`](#files-that-come-back) |
| `waits:--in` | With this argument it is a [command that waits](#8-commands-that-wait) |

`--json` is allowed for every command of the Floor, the rulebook and Review Desk, before the words or after them. `--db`, `--help`, `-h`, `-V` and the word `help` are never sent, and
`--version` only where a line has it. **No command
needs the right to sign off, because no command signs off.** Answers and rulings that `drafting-desk question set` and `drafting-desk ruling add` record are brought in by an agent, and are no sign-off.

**The lines are in [`resources/mac-commands.txt`](../resources/mac-commands.txt)**, and nowhere else. One line that cannot be read makes the whole list count as missing, and then everything is refused.

```text
read  floor who --project=
write review-desk evidence put --review= --file=<- --artifact= --dir=<@--file:evidence[].file,evidence[].thumb
```

Two are for taking a review. Neither needs the right to sign off, because taking is no approval. Repeating either changes nothing, so both can be called again after a call whose end is not known:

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
| `mcp` of all four | They stay on the joined Mac as the agent's connection. Each call goes over by itself, as an agent tool |
| `review-desk db path`, `review-desk db version` | They tell where the store is. That is a path on the other Mac, and nothing an agent can use |
| `review-desk harvest --from` | A folder of recorded answers, for tests. It would write made-up answers into the real record |
| `drafting-desk --db` | It names a store by its path |
| `drafting-desk linear refresh` without `--file`, with `--out` and `--workspace` | It makes a folder on the other Mac and prints commands with that Mac's paths. From a joined Mac: `linear show --area` names the tickets. Get them, and record them with `linear refresh --file` |

**What runs with the other Mac's means.** `review-desk post`, the agent tool `review_post` and `harvest` use `gh` and `git` there, with the login of that Mac. The rulebook starts the
Floor there, and Review Desk the rulebook. `floor freeze`, `thaw`, `notices`, `close` and `reopen` are for the user or on the user's word. They are
allowed as on the Mac with the records, they hold for all Macs, and they decide nothing that D-2 calls signing off.

*Example.* `floor say "Orders are fixed" --topic orders --lesson` goes over as
`"command":"say","args":[["","Orders are fixed"],["--topic","orders"],["--lesson"]]`, and the Floor is started with
`say --topic=orders --lesson -- "Orders are fixed"`.

### Agent tools

`agent-tools.txt` has 46 tools: 19 of the Floor, 9 of the rulebook, 8 of Drafting Desk and 10 of Review Desk. That list was made so that none of
them signs off, answers for the user or changes what the user decided. **They are allowed from a joined Mac.**

`review_post` goes over as a call of that tool, not as the command `review-desk post`, and it has no argument for a go-ahead line. For a Mac without the right
to sign off, Review Desk posts only what the user has approved, also on the user's own pull request.

A path would be one on the wrong Mac, so no path is sent. The list marks an argument that is one, and the check goes by the mark:

| Mark | What it is | From a joined Mac |
|---|---|---|
| `=<` | A file that is read: `figures[].png` of `drafting_add` | [The picture is sent](#6-files). A path in its place is refused: `file` |
| `=<*` | A folder that is read: `verify` of `drafting_export` | [Done on the joined Mac](#files-that-come-back), and never sent. A call with this argument is refused: `file` |
| `=>docs/desk/*` | A folder that is written to: `repo` of `drafting_export` | [`{"out":true}` is sent](#files-that-come-back), and the files come back. A path in its place, or a call without the argument, is refused: `file` |

A tool that names a file later needs its mark in that list first. A mark that cannot be read makes the whole list invalid.

These change nothing in the store: `floor_guide`, `rulebook_for`, `rulebook_list`, `rulebook_show`, `rulebook_guide`, `drafting_find`,
`drafting_read`, `review_find`, `review_search` and `review_read`, except that `review_read` with `messages` may note that they were read. `drafting_inbox` marks what it
gives out as read, as `floor_inbox` does. All others are to be taken as `write`. The tools of the Floor also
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

The lines are in [the same file](../resources/mac-commands.txt), below the commands. `{…}` stands for one part of the path:

```text
free      floor POST /close
sign-off  review-desk POST /api/v1/reviews/{id}/draft/approve
```

With taking a review came `sign-off review-desk POST /api/v1/reviews/{id}/release`, the user's own release.

**A message is free, and it is no approval.** A tool stores the `mac` and the `sign_off` of that moment with each message from a page. If `sign_off` was false, it says so in both
places: on the page, "from Laptop, no approval", and to the agent, `"mac_name":"Laptop","approval":false` beside the text. An agent must not take
such a message for a yes, whatever its words are.

*Test.* One that compares the lists with the tools in the bundle, before each release: every command and argument in their `--help`, every agent
tool, and every page route that is not `GET`. Something new in a tool fails it until it is put on a list or left off by name.
For the page routes that is `scripts/check-pages.sh`: each tool writes its own down in `docs/page-changes.txt`, and no release is built if one of them and the list differ.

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
  | The connection broke, and nobody has asked for this call with `wait` for two minutes since | 75, from the joined Mac itself: "Tower could not be reached for two minutes. Start this again when it is back" |
  | The app quits, or the records are being moved | 75, and which of the two |
  | That Mac is removed | 77 |

- **A call that was ended like this is `stopped`**, and not `ended`, so a laptop that wakes up hours later and asks gets 75 and not the code of a signal.
- **Of the commands, only those with a `waits:` mark are ever ended.** For any other one `stop` only means that the answer is not wanted now. It runs to its end, and its result is kept.
- **An agent tool is ended 45 seconds after nobody waits for it any more**, as [on one Mac](tool-agreement.md#the-mcp-process): after a `stop`, two minutes after a break in which nobody asked for it, or when its Mac is removed. If it is done
  before that, its result is kept. After that the answer is `unknown`: it may have been done, so the agent looks before it does it again. It is never told that nothing was done.
- They can wait on without a limit of time. An agent tool never waits: `floor_inbox` has no `wait`.

```json
{"stop":{"number":"7f3a9c0e5b1d4e2f8a6b0c9d1e2f3a4b","age":12}}
```

The answer is `{"stopped":true}`, or `false` when the call goes on.

- **A `stop` for a number that is not known notes that number, and the call never runs.** Every exchange has a stream of its own, so a `stop` can overtake its call. `age` means the same as in an `ask`: with it the call that arrives later is `never`, and without it, or if the numbers are not whole since then, `unknown`.
- **The two minutes begin when the last open `ask` with `wait` has ended.** That the Mac is back does not help if the program is not. A break counts for the connection that broke: if the Mac is back on a new one before the end of the old one is noticed, that late end ends nothing that is asked for on the new one.

**After the app was killed**, its tools can still run. The next app ends the commands that wait, and sees that they are gone, before it takes any call or answers any `ask`. What they took is given out again, by [`lost`](#what-was-read-and-never-arrived). Any other command runs to its end, and its call is `unknown`.

- A process is ended only if its number, the time it began and its program are as noted. A tool is started paused, noted, and only then let go, so none begins that is not noted.
- If one cannot be ended, or it is not known what was left, the log says so, and only calls that wait are refused. An `inbox` without `--wait` still runs then. What the program that is left takes after that is marked as read, and nobody gets it.

### What was read and never arrived

Reading an inbox marks the messages as read, and then the answer can be lost for good: the laptop sleeps, or the agent's command was stopped. This is not only so for commands that wait. So the tool can give such messages out again.

| | Which |
|---|---|
| **They mark messages as read** | `floor inbox`, `floor read`, `drafting-desk inbox`, and the agent tools `floor_inbox`, `floor_read` and `drafting_inbox` |
| **They ask for an inbox** | The same without the two that read one thread |

1. Whoever gave the answer to the agent says so: the launcher when it has written the whole output without an error, the MCP process when it has written the reply. Not if the output did not come. It sends `{"got":{"number":"…"}}` over `calls.sock`, for each call in the first row and for [some others](#which-answers-are-confirmed), and the app
   passes it on. The answer is `{"got":true}`. A `got` that cannot be sent is dropped, and those messages come twice.
2. **A call of the first row is lost** if it is `ended`, `stopped` or `unknown`, has no `got`, and `stop` was sent for it or two minutes have gone by since.
3. **Only a call that asks for an inbox carries `lost`**: all lost calls of the same agent to the same tool. The same agent is `mac` and `workspace`, or `mac` and `session` outside Allele, by [the one rule](#2-who-made-it). Without either there is no `lost`.
4. A tool notes the call's number with whatever that call marked as read. When it is asked for an inbox it **first takes back the marks of all calls in `lost`**, also those from another drafting session, and then answers as usual.
   **With `again` it gives out what it has just taken back**, as a plain look does, and not the messages of the look before. A number that it does not
   know, or whose marks it has taken back already, changes nothing.
5. **A number leaves `lost` only when a call that carried it was itself got and ended with 0**, or after 24 hours. Until then every inbox call carries it. No other call, such as `floor say`, touches it.

`floor brief` is not among them: it stops notices for what it showed, but leaves the messages in the inbox. In Review Desk a message is marked by its number, after the agent has it, so the same command can simply be given again.

So a message is given out **again rather than never**. The agent can see one twice only if its first answer arrived and the `got` for it did not. The number of a message is the same both times.

*Test.* Break the link for 20 seconds while `drafting-desk inbox --wait` waits, and write on the page in that time: the agent gets the message once. Break it for three
minutes: the page stops showing "listening", and the command ends with 75. A message written in those three minutes comes with the next plain `drafting-desk inbox`, also after `/clear`. The same with `floor inbox --wait` and the agent tool `floor_inbox`. Lose the answer to a `floor inbox`, run `floor say`, then `floor inbox`: the messages come. Lose that answer too: they come with the next one. Two agents outside Allele on one Mac: neither gets
the other's. Kill the command on the joined Mac: the process on the other one is gone within five seconds.

### Which answers are confirmed

A `got` also says that the Mac with the records may take that answer out when [it needs the room](#what-is-kept-of-an-output). Until then `millryte call` still gives it out.

| The answer | Is confirmed |
|---|---|
| Of a call that marks messages as read | Always, once all of it was written |
| Of any other call, 64 KB or more, both outputs together | Once it was given to the agent. Also if whoever reads it stops before the end, as with `head`: nobody wants the rest. It then sends `"all":false` |
| Of any other call, less than that | The same, but only if it says [`confirm`](#the-answer). Otherwise each small command would need one exchange more |
| Of an export, with its files | Always, once they are written there |
| Of an export whose files did not come or could not be written | Never |
| Without its output: `too_large`, `gone` or `no_room` | Never |
| Cut off on its way, or not written because of any other error | Never |
| Fetched with `millryte call` | Never: nobody there knows whether that call marked messages as read |

- **What becomes of a `got` changes nothing for the command.** Its output is written before, and its exit code stays. It is given up after five seconds, whatever hangs.
- **`"all":false` in a `got` says that whoever read the answer stopped before its end.** The Mac with the records then leaves a call that marks messages as read unconfirmed. It decides that, and not the launcher, which can be older than such a command and take it for any other. An app that did not know `all` would confirm it, but there is none: no release before this one could join another Mac.
- `confirm` never makes an exception to the first row.
- **A launcher that does not know `confirm`** ignores it, and confirms the first row only. Its other answers stay for 24 hours. An app that does not send it still takes each `got`.

*Test.* Fetch more than the room holds, one answer after the other, small ones and large ones: every call is taken. Cut a large answer: it is not confirmed, and `millryte call` gives it out. Let the `got` fail and hang: output and exit code are the same.

## 9. Notices and session states

A tool wakes a session, or asks how it is, through the Allele on its own Mac. For sessions on other Macs it asks Millryte, **in the same words**.

**Millryte's socket** is `~/.millryte/sessions.sock`, on the Mac with the records. **`~` is the home folder that macOS has for the user, not `HOME`**, and a tool uses it only if it belongs to the user and has mode 0600. Otherwise the
one who asks could choose who answers. It speaks `allele.ext/1`, one line of JSON each way, and
covers the sessions of **all** Macs, its own too. A tool uses it when it has a caller object or `mac` in its start line, and Allele's own
socket otherwise, as today.

**It is there as long as `mac.json` says that this Mac has the records**, also when no other Mac is approved any more, and it goes when they move away. Neither needs a
new start of the app. While no Mac has it during a move, a tool keeps its notices and tries again.

| Request | What is added to Allele's own |
|---|---|
| `hello` | Nothing. Millryte answers it itself, with `"granted":["observe","prompt"]` and `"prompt_guards":["unsent_text"]`, because it makes sure of that guard on each Mac before it passes a notice on |
| `sessions_list` | Each session has `mac` and `mac_name`. Beside `sessions` stands `"macs":[{"id","name","reached":true}]`, with every approved Mac. `reached` is `true` only if that Mac's Allele gave its list just now. It is `false` when the Mac is away, and also when no Allele runs on it or it gave no answer |
| `sessions_status` | The request names `mac` |
| `sessions_prompt` | The request names `mac` and `notice`, the notice's own id |
| `prompts_verify` | The request names `mac`. Today's Allele does not know it, and Review Desk then records the weaker basis, as today. **A yes from a Mac that may not sign off counts as the weaker basis too**: what is typed there is no go-ahead of the user. Millryte then answers `permission_denied` in its place. It looks that up when the yes has come, so a right that was taken away meanwhile does not count |

**These four and nothing else** pass from one Mac to the other. Nothing here starts, interrupts or discards a session. On the way over, the line is:

```json
{"sessions":{"op":"sessions_prompt","session_id":"9f2c1a7b-0000-4000-8000-000000000002","notice":"floor:1684:9f2c1a7b:5d0e93b7a1c4f268","prompt":"[From the Floor, ...] ..."}}
```

and the answer is Allele's own, unchanged, or an error of the same form with one of four new codes: `cannot_reach`, `not_known` and `not_approved`, below, and `permission_denied` for `prompts_verify`. A tool that does not know a code tries again later.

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
- **`notice` is what makes it once.** Every tool puts random digits into each new id, because a store that was put back can give out a number again. The Mac with the session notes it in `~/.millryte/notices.db`, on the disk, before it asks Allele, and Allele's answer after. If an
  id comes again that was delivered, it gives the same answer and types nothing. If it was noted and has no answer, because Millryte ended in between, that is
  `prompt_delivery_unconfirmed`. Ids are kept for 30 days. **Those are days in which Millryte ran there**, and not what the clock of the Mac says: a clock that is wrong
  once would otherwise forget them all.
- **The id is looked up before anything else**, also before the state of the session, and it alone counts: not the `session_id`, and not which Mac sent it. Otherwise a
  notice that was typed long ago could get the answer `session_busy`, and the tool would send it again under a new id.
- **Only these answers of Allele mean that nothing was typed**, and the same id may be tried again: `bad_request`, `capability_not_granted`, `session_not_found`, `session_busy`,
  `session_awaiting_person` and `session_not_live`. Allele gives them before it types. **After any other answer, and after none, it may have been typed**, and Millryte
  answers `prompt_delivery_unconfirmed`. That is also so for `internal`, which Allele says when the session goes away after the text was in it.
- **Before the id is noted, Millryte asks Allele for the state of the session**, on the same connection. With no workspace open Allele says hello, and answers every notice
  with `internal`, although it typed nothing. Asked for the state, it says `session_not_found`. Then nothing is noted, nothing is typed, and the same id may be tried again.
  If the last workspace closes between the two, the notice counts as one that may have been typed.
- **If an id comes again while Allele still has it**, the second one waits for the first and gets the same answer. Allele has 5 seconds to say hello and 45 for the notice, so
  both end before the 60 seconds below are over. The state of the session is in the 5.
- **A session whose workspace is closed in Allele has not ended**, but Allele neither lists it nor knows its id then. The same is so for all sessions while Allele has no
  window open. So each Mac remembers in `notices.db` which sessions its Allele has listed, or named when it was asked for a state, and gives a session that is missing as `suspended`, in the list and as a state. A notice
  for it gets `session_not_live`. It leaves the list as soon as Allele says `archived` or `done`, and counts as ended when it was not listed for 30 days in which
  Millryte ran there. One list asks Allele about 5 of the missing ones at most, so with many of them it can take some lists until that is seen. A session that
  was discarded, and of which Allele has no archive any more, is called suspended for those 30 days. A list is empty with `reached: true` only if nothing is remembered.
- **Each Mac gives its own sessions only.** Since 0.31.0, Allele also lists those of the Macs that are paired with it, with a `machine`. Such an entry is left out and not
  remembered, and its id gets `session_not_found`, also for a notice: the other Mac's Millryte gives it. **It says nothing about a session with the same id here.** Allele's
  Session Sync makes such a copy. The own one stays remembered, and is `suspended` while its workspace is closed. Both Macs need a Millryte that does this. Up to 0.19.1 it
  gave the others as its own, so each notice came twice. What it remembered of them with a `started_at` of 0 is dropped when a newer one opens `notices.db`. Allele's own
  always have a time.
- **One odd entry in Allele's list costs no session its notices.** Without a `project` it gets the one it had, or an empty one, and `input` is `unknown`, so nothing is sent to
  it for now. Without a `session_id` it is left out, and its session counts as missing, as above.
- `notices.db` belongs to its Mac. It is not moved, copied or set aside with the records.
- **If a Mac cannot open its `notices.db`, no agent there is told of anything**: without the ids a notice could be typed twice. On the Mac with the records there is no
  `sessions.sock` then, so the notices to all Macs stop, also those to its own sessions. On a joined Mac only its own do. The tools keep the notices. Millryte tries again
  after 1 second, then after twice as long each time, up to 30. After a minute the menu and `millryte status` say so until it works again. **It never deletes or replaces
  the file by itself.**
- **If `notices.db` stops working after it was opened**, on a full disk for example, only the notices to the sessions of that Mac stop. On the Mac with the records
  `sessions.sock` stays, because the other Macs have a store of their own. From the first notice that fails Millryte tries the store in the same steps, and says so in the same
  way, also if no further notice comes.
- **A damaged `notices.db` is set aside by the user only**, with Millryte quit: `notices.db`, `notices.db-wal` and `notices.db-shm` go into another folder and are kept
  there. The next start makes an empty one. Only for a file that the log calls malformed or not a database: a full disk, missing rights and a file of a newer version go away without it. **The price:** a notice whose
  answer was lost just before can be typed a second time, and a session whose workspace is closed at that moment counts as ended until Allele names it again.
  At the very first start the file is empty, too, so a session whose workspace is closed then counts as ended in the same way.
- **While an answer is `not_known`, the tool sends that session nothing else**, and keeps the text of that notice as it was. An id always has the same text.
- An id is made by the tool, up to 200 plain characters, and begins with the tool's name. It names one notice to one session.
- **A notice needs an Allele that looks for unsent text** (`unsent_text` in `prompt_guards`). The Millryte beside it checks that, and answers `cannot_reach` with a text that
  says to update Allele.
- `prompt` follows Allele's own rules: up to 4,000 characters, and a first line that says who writes, and that it is not the user.
- **An answer is waited for** up to 60 seconds, because Allele waits until it has seen the session start. Each Mac is asked by itself, so one that is away does not slow
  down the others. For one that is not connected the answer is `cannot_reach` at once.
- **For a list and a state each Mac has 2 seconds**, because Review Desk waits 3 for its answer. One that is slower has `"reached": false` in that list, and the answer for a
  state is `cannot_reach`. Only a notice has the 60.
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
- The start line has no `mac`. No socket `sessions.sock`, no `calls.db`, no `notices.db`, no listener on the network.
- Every output, exit code and row in a store is the same as before. A tool without Millryte behaves as today too.

**The version of [the other agreement](tool-agreement.md#changing-this-agreement) stays 1.** A tool may ignore the new field in the start line. The variable and
the header appear only on Macs that were joined, for which all tools come in the same bundle and know them. The link has its own number, also 1.

*Test.* All tests of the last release pass unchanged. Compare the environment, the start line and the files in `~/.millryte` before and after, on a Mac that never joined.

## 11. Moving the records

The Mac with the records gives them to one that has joined it, and then uses them there. Here **Old** is the Mac that has them when the move starts, **New** is the one that gets them, and **Third** is any other joined Mac.
On the way back the names are the other way round.

1. **At every moment one whole, checked copy is the valid one, and never two Macs give out records.** Between Old's word and New's first tool nobody does. That is one message, or longer if the link breaks just there. **The one exception is [taking the records back](#leaving-and-taking-the-records-back)** without New, which the user has to ask for.
2. **Old's last line in `moves.json` alone decides.** `mac.json` is what the programs read. It follows from the last line, and the other Mac hears of a line only when `mac.json` allows no more than that line. Before the line `given`, every stop leads back to Old. After it, every stop leads on to New.
3. **Only a click in the menu of the Mac with the records starts a move.** There is no command, no agent tool and no line from another Mac for it.
4. **A silence is never an answer.** Who does not know waits, asks again, and gives out nothing.

```mermaid
sequenceDiagram
  participant T as Third
  participant O as Old
  participant N as New
  O->>N: offer, for the trial
  N->>O: fetch, then checked
  Note over O: The user clicks "Move Now". Calls end, the tools stop
  O->>N: offer, the copy that decides
  N->>O: fetch, then checked
  Note over O: Line gives, then joined to New. Its folders are set aside
  O->>N: still
  N->>O: Yes, I have this copy
  Note over O: Line given, on the disk
  O->>N: given, with the list of Macs
  Note over N: Line takes, then role records, then the tools start
  O->>N: how, over a new connection
  N->>O: done, with a result for each tool
  T->>O: where
  O->>T: moved, to New
```

### What stands in `moves.json`

`~/.millryte/moves.json` has one line for each step of a move that this Mac has given or taken, the oldest first: `{"format":1,"lines":[…]}`. **No line is ever removed or changed.** A Mac that never moved its records has no such file. Only the app reads it.

| `kind` | On | What it says |
|---|---|---|
| `gives` | Old | It has begun to give its records away. A stop leads back |
| `given` | Old | The records are New's. **This line decides** |
| `done` | Old | New has said that it has the records and has tried its tools |
| `undone` | Old | The records are back, and that move never goes on |
| `takes` | New | It has heard that the records are its own, and goes on by itself from here, also without Old |
| `gave_up` | New | It will never take this move, because it has left. It changes no role and is passed over |
| `joined`, `records` | Both | This Mac took that role in another way, after a move. Without these it could never join a third one |

| Field | In | What it says |
|---|---|---|
| `mac` | Every line | The id of the Mac that the line belongs to. A line of another Mac gives nothing |
| `kind`, `move` | Every line | See above, and the id of the move: 32 random hexadecimal characters, never used again |
| `other` | Every line | The other Mac: `id`, `name`, `host` |
| `copy` | `gives`, `given`, `takes`, `gave_up` | Which copy |
| `sha256` | `gives`, `given`, `takes` | Of the list, over its bytes as they are sent |
| `macs` | `gives`, `given`, `takes` | The approved Macs. They do not stand in `mac.json`, because a joined Mac has none there |
| `archive` | `gives`, `takes` | Old: the folder that the records go to. New: the folder with its own old records |

**The line is written first, and `mac.json` follows.** `mac.json` names the last line in its field `line`, `{"kind","move"}`, so an older `moves.json` is noticed. An older `mac.json` is noticed as well, because the last line decides what it has to say.

**Where the two do not fit together, nobody knows who has the records, and the app gives out nothing**: it starts no tool, opens no page and has no link. That is so if

1. `moves.json` cannot be read, or has a `format` or a `kind` that this version does not know,
2. it is missing, but `mac.json` names a line or a folder of old records has a mark of this Mac,
3. `mac.json` names a line that is not in it,
4. `mac.json` does not say what follows from the last line. The app can put that right by itself, and until it has, nothing is given out.

- **The launcher reads only `mac.json`.** So in these cases commands and agents on that Mac can go on reading and writing the stores, and the app does not say that everything has stopped. That never makes two Macs that answer: before `given` is written, Old's places hold no store any more, and New has the only records once they are in theirs.
- **An update is installed all the same**, because the newer version can be the one that knows more. It copies, backs up and puts back no store then.
- **A new key makes a Mac another one**: a home folder that was copied to another Mac, or a lost `mac.key`. The lines and marks of the old id give it nothing, and `line` leaves `mac.json` together with the old id. A key that is there and cannot be read is no missing one: nothing is given out and nothing is changed.
- **On a joined Mac the lines of the old id still forbid.** Joining again, leaving and setting its own records aside are refused, unless the last line, `gave_up` passed over, is `done` or `joined`, or there is none and `mac.json` names no line that is missing. Its folders can be half moved. A copy in `incoming` does not forbid: `given` only ever comes to the old id, so this Mac can never take it.
- **If `moves.json` is missing on such a Mac, and a folder of old records has the mark of the old id**, joining again and setting aside are refused as well, also when `mac.json` names no line: a move had begun, and nobody can tell how far it came. The way out is the question to the user that a lost `moves.json` needs in any case.
- **Where two rules differ, a refusal wins.**
- **The way out:** the user can go on with the records on this Mac after a question of its own. It is needed when `moves.json` is damaged or lost, also with the only records there are, and after a new key in the middle of a move. That is built before the button that starts a move is offered.

### What stands in `mac.json`

The rows for taking back and for two Macs with records become lines of `moves.json` when that part is built: `takes_back`, `has_back`, `stopped`, `steps_down`, `stepped_down`, and the user's choice.

| Field | On | What it says |
|---|---|---|
| `"line":{"kind","move"}` | Each Mac with a `moves.json` | The last line there when this file was written |
| `"before":{"mac","ids":[…]}` | Each Mac that a move has reached | The other Macs that had the records before, for [the numbers of calls](#the-numbers-of-calls-after-a-move) |
| `"taking_back":{"mac","id"}` | A Mac that is `joined` or `stopped` | It has begun to take the records back, or to go on alone, and each start goes on with it |
| `"taken_back":{"mac","moves":[{"id","other":{"id","name","host"},"gone"}]}` | A Mac with the role `records` | It took the records back, or went on alone, without the other Mac. **It stays for good**, and this Mac goes on looking for the other one until that is settled. `gone` is the user's word that the other one never comes back |
| `"stopping":{"mac","id"}` | Both, still with the role that they had | [Two Macs have records](#two-macs-have-records), and this one waits until nobody has a store open |
| `"role":"stopped"`, with `"two":{"mac","id","other":{"id","name","host"},"decides","macs":[…],"keep","counted"}` | Both | Nothing is given out until the user has chosen. `decides` is the Mac that decides, `macs` the approved Macs, and `keep` the choice, or `null`. `counted` is the name of the file with the numbers |
| `"stepped_down":{"mac","id"}` | One of them, with the role `joined` | The user chose the other one |

- **`mac` is the `id` of the Mac that the field belongs to, and it counts only there.** So a copy of the file on another Mac starts nothing. `id` names the move.
- **`records`, `joined` and `stopped` are all the roles.** For `stopped` the launcher and the app end with 75 and say why. A tool that finds it refuses with 78, as for each role but `records`, and so does a launcher that does not know it.
- **Written means: on the disk.** That holds for `moves.json` as well. The file and its folder are written through with `F_FULLFSYNC` and then read back, in this run of the app. After an error, and after a start that finds the line there, that is done again before anybody hears of it: what can be read
  may only be in memory, and after a power cut the older file could be back.
- While a move is open, or `taking_back`, `stopping` or `stopped` is there, the Mac installs no update.

### What the two Macs say to each other

A move has one kind of exchange. Each line but `where` names the move by its `id`. `copy` names the one copy that a line is about:

| Line | From, to | What it is | Answer |
|---|---|---|---|
| `{"move":{"id","open":{}}}` | Old, New | Listen for me, and for nobody else, for two minutes. So both questions of macOS come before anything is held | `{"open":{"host":"…"}}` |
| `{"move":{"id","offer":{"copy","trial","bytes","sha256"}}}`, then the list | Old, New | There is a copy to fetch. The list comes after the line, because it can be longer than a line | `{"offer":true}`, at once |
| `{"move":{"id","fetch":{"copy","file","from"}}}` | New, Old | One file, by its number in the list, from this byte on | `{"fetch":{"bytes"}}`, then at most 64 MB. Refused if the copy is gone or has changed on Old, see `no_copy` |
| `{"move":{"id","checked":{"copy","wrong":[…],"bytes"}}}`, then what New found | New, Old | New has checked the copy. `wrong` is empty, or says what is wrong, a sentence each. `bytes` is the length of what follows | `{"checked":{"wrong":[…]}}`: what Old finds when it compares |
| `{"move":{"id","still":{"copy","sha256"}}}` | Old, New | Do you still have this copy? `sha256` is that of the list | `{"still":true}` or `{"still":false}` |
| `{"move":{"id","given":{"copy","macs":[…]}}}` | Old, New | The records are yours | `{"given":true}`, once the line `takes` is written. `{"given":false}` if New has given this move up, and then never `true`. Refused with `no_copy` if New does not have this copy whole |
| `{"move":{"id","how":{}}}` | New and Old, each to the other | What about this move? | [One word](#how-a-move-stands), and what belongs to it |
| `{"move":{"where":{}}}` | Third, Old | Where are the records? It names no move, because Third knows none | `{"moved":{"id","name","host"}}`, or `{"here":true}` from a Mac with the role `records`, or refused with `moving` |
| `{"move":{"id","two":{…}}}`, `pick`, `picked` | See [below](#two-macs-have-records) | | |

- **Whether a stream is about a move is decided by how its first line begins**, before `moving` is said, on both Macs. It is about a move if it begins with `{` and then `"move"`. Spaces before each of the two change nothing. A Mac looks at the first 64 bytes at most, and for 30 seconds at most. Any other stream goes on whole to where it always goes. If the 30 seconds end before that is clear, the stream is ended without an answer.
- **During `open` Old makes sure that it can reach New.** Within the two minutes Old connects to that host, checks New's key, and closes the connection again. It tries until one connection gets through, because the user may still have to answer macOS. If none does, the move does not begin, nothing has been held, and the menu says which Mac could not be reached and what to do if macOS asks.
- **`checked` brings at most 64 MB**, as any exchange. More is refused with `too_large`. With an empty `wrong` and `bytes` 0 it is refused with `malformed`, because then nothing was checked.
- **One Mac may have 16 lines about a move at once here**, and all Macs together 64. The next one is refused with `unavailable`.
- **Each line counts only from the Mac that it can come from in this move**, by the key of its connection. Any other is refused with `not_allowed`, and hears nothing about the move. A Mac that is not approved gets no connection, as always.
- **A Mac with the role `records` or `stopped` never takes an `offer` or a `given`**, and a joined one takes them only from the Mac that it has joined. So no old copy can come over records that are in use.
- **`no_copy` means: this Mac does not have this copy whole.** It is a refusal, and never the same as `{"given":false}`.
  - **To `fetch`, before `given`:** it is for good, and the move goes back.
  - **To `fetch`, after `given`:** Old still has the records, set aside and compared in step 4. So it makes the same copy again from them, under the same `copy`, and answers `unavailable` meanwhile. Only if they do not fit the list either does it say `no_copy`. Then both Macs tell the user, and neither deletes anything. That is until `done`.
  - **To `given`:** New has lost its copy. Old offers the same one again, with its list, and New fetches it anew. Old says `given` again as soon as New answers `how` with `waiting`, and at each connection.
- **`unavailable` means that the same line can be said again later.** After any other refusal nobody says it again by itself, **but for `given` and `how`**: these are said at each new connection, whatever was refused before.
- **New says yes to an `offer` before its disk has seen the names.** If the disk cannot have them, because two are one name there or a path is too long, New says so with `checked`: the sentence in `wrong`, `bytes` 0, and nothing after it.
- **`fetch` and `checked` count only for the copy that Old offers now.** The trial's and the one that decides belong to the same move, so what New says late about the one never counts for the other. After `given` that is the copy that was given, and `checked` leads nowhere back, whatever is wrong. After `done` Old refuses both, `fetch` with `no_copy`: it has deleted the answers in it on purpose, makes nothing again, and tells nobody.
- **While New is not free**, it refuses `open`, `offer`, `still` and `given` with `unavailable`: another move is open there, also one in which it gave its records away and has not heard `done`, or its user joins another Mac or leaves. **What New has already written about this move comes first**, also while it is not free: to `given` it says `{"given":true}` after the line `takes`, and `{"given":false}` after the line `gave_up`.
- **A Mac that is in `macs` twice** counts once, and may sign off only if both entries say so. **What New refuses in the list of `given` it refuses each time, and then nobody gets the records.** So Old reads its own `given` as New will, before step 3, and the move does not go on if that line is too long, an id is none, or a Mac is there twice.
- **While New's own old records are not all set aside**, it refuses the `offer` of the copy that decides, `still` and `given` with `unavailable`.
- **The answer to `how` is one word with an object**, `{"how":{"<word>":{…}}}`. It is empty for `open`, `taken_back`, `taking`, `gave_up` and `unknown`. The others are `{"over":{"undone":true}}`, `{"over":{"undone":false}}` or `{"over":{}}`, `{"waiting":{"copy"}}`, `{"given":{"copy","macs":[{"id","name","sign_off"}],"done"}}`, `{"done":{"tools":[{"tool","wrong"}],"macs":["<id>"]}}` and `{"moved":{"id","name","host"}}`. `wrong` is `null` for a tool that runs as it should.
- **One Mac that is not approved gets a connection all the same:** the one that New took these records from, if the user on New has taken it off the list. It may ask `how` about this one move, and nothing else on that connection. For all else it is an unknown Mac, with the same limits on how often it may ask. It hears `done` with both lists empty. Otherwise it would wait for good.
- **New connects to such an Old by itself, and also to one whose move it gave up**, at the host that its own line names. Otherwise nothing would connect the two: New may not listen at all. Each may ask `how` there, and nothing else. A Mac that may only ask `how` gets 16 streams at once and not 512. The hello of that connection names no tools. If it is approved while it is connected, because New has the records now or the user puts it on the list again, that connection is closed. It comes again, as any approved Mac, with all its streams. It is not made to the Mac that New has joined, because the usual connection is there.
- **`fetch` gives out only the files of the list, by number, only to New, and only while the move is open or given.** Neither Mac sends a path that the other one opens. The names in the list follow [the rules for a `name`](#6-files), and New refuses the whole list over one that does not.
- **A file larger than 64 MB is fetched in pieces**, so [the limit for one exchange](#1-a-call-and-its-answer) stays. After a break New goes on at the byte it has. It keeps a file only if its SHA-256 is the one in the list. If nothing arrives for 30 seconds, it asks again.
- Old and New must have the same version of Millryte, and so the same tools. **That is looked at only for `open`**, on both Macs, and refused with `versions`. Old says `open` before the trial and again after "Move Now", before anything is held, because one Mac can be updated in between. Any later line counts whatever the versions are: otherwise nobody would get the records after an update in the middle of a move. Third can be older: it answers and asks what it knows, and gets `moving` until it is updated. **So `link` stays 1.**

### A copy and its check

**The list has everything that moves:** for each tool the store, the files beside it, the rows of each table, and what the running tool says in `/health`, and `calls.db` in the same way. Each file has its size and its SHA-256.

- **Every copy has a `copy` of its own**, 32 random hexadecimal characters. The trial's and the one that decides are two, also if nothing differs.
- **What was offered stands beside the copy**: `list.json`, the list as it was sent, and `offer.json` with `id`, `copy`, `trial` and `sha256`, written last. Both are on the disk before New counts the copy as offered. If `offer.json` is missing or damaged, the copy counts as the trial's. That is never a reason to delete it. If it cannot be read just then, nobody knows.
- New writes it to `~/.millryte/incoming/<copy>/`. Before it writes anything there, it takes away the `ready.json` that is there. A file that an earlier copy of the same move has with the same SHA-256 is not fetched again.
- **New finds its own numbers**, and never repeats Old's: it hashes, counts, checks each store with SQLite, and runs each tool in safe mode on a second copy. Only if nothing differs, and all is on the disk, does it write `ready.json`, with the `copy` and the SHA-256 of the list.
- **A tool that has no store in the copy has to say that it has none.** No answer, a version, or any row there stops the move. `calls.db` has to be there in every case: without it a call could run twice.
- `ready.json` gives no right to use the copy. An error while reading it is not "none".
- `none_there` in the answer of `review-desk evidence gather` does not stop the move, but the user sees each such run by name before "Move Now". `failed` stops it.

### The steps

**First a trial, with everything running.** SQLite copies the stores while the tools use them, and New fetches and checks the copy as in step 2. Nothing is refused, stopped or decided, and the menu shows what was found. Only then does it offer "Move Now".

| Step | What happens | A stop here leads |
|---|---|---|
| 1 | Old refuses new calls, ends those that wait, and gives the others [five minutes](#5-call-numbers). It stops its tools and takes the update lock alone. Nobody else may have a store open | Back |
| 2 | Old makes the copy: SHA-256, copy, SHA-256 again, and all three are equal. New fetches and checks it, and Old compares | Back. New asks `how` |
| 3 | Old saves its list of Macs once more, then writes the line `gives`. It makes the folder for its records, with the list and a copy of `calls.db`, and once both are on the disk it writes into the `about.json` there that they were given to New. Then `mac.json` says `joined`. It goes on listening | Back |
| 4 | Old sets its four folders aside, and compares their SHA-256 with step 2. A difference means that somebody wrote late | Back |
| 5 | Old asks `still`. New hashes the files anew. No answer within 60 seconds is a no | Back |
| **6** | **Old writes the line `given`**, and then names it in `mac.json` | **On, to New** |
| 7 | Old says `given`, each time that New connects. New writes the line `takes` | On |
| 8 | New takes the rows of `calls.db` into its own, and only then puts the four folders in their places. So all four in their places prove that the calls are in, too | On. Each folder is looked at: done, or not yet |
| 9 | New writes `records`, with the list of Macs, itself taken off and Old added. **Old may not sign off there**, as any Mac that is new in a list, until the user allows it on New. It closes its connection to Old with the reason `moved`, number 10. **Not with `left`**, which would take it off Old's list | On |
| 10 | New starts the tools and compares `/health`. Old connects to New, as a joined Mac does, and asks `how` until New says `done` | On |

- **Back** means: Old compares its folders with the list of the copy, puts them in their places, takes out the mark, deletes the list and the copy of `calls.db` beside them, writes the line `undone`, then `records` with its list into `mac.json`, and takes calls again. That move is over and never goes on, also not after a restart. **A file that cannot be deleted keeps nobody from the records**: the rest goes on, and each start tries it again.
- **The line `undone` has `"fits":true` if the records that came back are those of the copy, each file of them.** Otherwise the field is missing: something differs, there is no list, or it could not be compared. **The comparing never keeps the records away**, and the app says that they are not known to be those of the copy. After a stop the next start compares again, wherever each folder is by then.
- **Then Old keeps the copy that it sent, too**, without what calls have said: it can be the only good set there. It goes to `~/.millryte/kept-copies/<copy>/`, and only the user deletes it, also when this Mac has a new key or `moves.json` is lost.
- **As long as it is not known whether the line `given` is on the disk, it counts as there.** The disk can fail just after the file is in its place. Old does not go back then, says nothing and gives out nothing, looks again every second, and goes on with what it finds.
- **A move begins only if all its lines fit into `moves.json`**, which is read up to 4 MB. Old looks before `gives`, and New before it says yes to `open` or `offer`. Otherwise a line after `given` could fail for good.
- **`done` means that New has written `records` and has tried to start the tools**, not that all are well. It has a result for each tool. Otherwise Third would wait for ever, and a repaired version could not be installed. **Old shows "done" only from New's own answer**, never because it hears nothing.
- **Until `done` Old goes on listening**, and gives out the copy again if New asks for it. **Old keeps the list and a copy of `calls.db` in the archive, beside its four folders**, from step 3 on. So it can make the same copy again if both Macs have lost theirs. The copy of `calls.db` holds what calls have said. It is deleted together with those answers after `done`. Each start looks into the archive for it. After `done` the list stays: it has names, sizes, counts and what `/health` said, and no answers. If the move goes back, both go before the line `undone`.
   After it Old keeps listening for the Macs on its list, takes [what calls have said](#what-each-mac-knows-about-itself) out of its own `calls.db`, and leaves the numbers.
- **From step 1 on every call is refused with `moving`**, from Third, from New, and from step 3 on also those of Old's own agents. After `done` Old passes its own on to New, as any joined Mac.
- **What an app does as soon as it reads `joined`** looks at `moves.json` first: a Mac whose move is not over sets no folder aside, deletes no answer, and does not take new records for a fault.
- **While a move is open, neither Mac leaves or joins another one**, and the user is told: "The records are being moved to or from this Mac. Wait until that is done." On Old that is from the line `gives` until `done`. Otherwise `given` would never be said again, and nobody would have the records. On New it is from the `offer` of the copy that decides until step 9. **That holds on New after a restart too**: a whole copy in `incoming` that is not the trial's, without the line `gave_up`, counts as an open move, until Old has said `over`. New writes that down.
- **New says yes to `still` only once it has written down that it does** (`promised` in `mac.json`). From then on it neither leaves nor joins another Mac, also after a restart and without the copy, until Old says `over`, the user gives the move up, or New takes the records.
- **Before `takes` there is one way out**, for an Old that is broken: once it could not be reached for ten minutes,
  the user can leave after a question. New first writes the line `gave_up`, then it leaves. **`takes`, `gave_up` and each word about the move are written and said under one lock**, so only one of the two can ever be there, also if `given` arrives while the question is open. If Old comes back in just that moment and hears `{"given":false}`, it takes the records back at once and without a question, because New can never take them. After `takes` there is no way out: the records are New's.
  - **Once New has left, Old hears of it only if New can reach it**, see [above](#what-the-two-macs-say-to-each-other). A silence is no "never", and neither is a New that is off or refuses Old. Then Old has the way with a question, ["Use the Copy on This Mac…"](#leaving-and-taking-the-records-back), after the same ten minutes. It never waits for New for good.
  - **The copy stays on New, where it is, until Old says that it uses its records again.** The question before leaving names the place, and the menu goes on naming it for as long as it is there: "A copy of Tower's records is in …. Keep it until Tower works with its records again." When New deletes the copy is said [below](#how-a-move-stands). The user can always delete it.
- **If the disk of New is full after step 6**, it waits, tries again and says so. The records are its own, and nothing is lost.

### How a move stands

To `how` there is one word. Old gives it under the same lock that step 6 needs, so it cannot change while it is said.

| Old says | When | New |
|---|---|---|
| `open` | The move runs in this app and is not decided. Or `given` is not known to be on the disk yet | Keeps the copy and asks again |
| `over`, with `"undone":true` | The line `undone` of this move is written with `"fits":true`, and Old has the role `records` | Deletes the copy, if it has not written `takes` |
| `over`, with `"undone":false` | The same, but the line has no `"fits":true`. Old has its records back, and it is not known whether they are those of the copy | Is free, and keeps a whole copy |
| `over` without `undone` | Old has the role `records`, and no line about this move. It can have been restored from a backup from before the move | Is free, and keeps a whole copy |
| `given`, with `copy` and `macs` | Step 6 is written. `given` has `"done":true` once Old has written the line `done`. If it is missing, Old has not | Writes `takes` |
| `taken_back` | `taking_back` or `taken_back` is written | Deletes the copy, if it has not written `takes`. Otherwise [two Macs have records](#two-macs-have-records) |

| New says | When | Old, after `given` | Old, after `taken_back` |
|---|---|---|---|
| `taking` | The line `takes` is there, and the role is not written | Asks again | [Two Macs have records](#two-macs-have-records) |
| `done`, with a result for each tool and the ids of the Macs that have come | A line `takes` is there, and New has the role `records`. For good, also after each restart | Lets go. It shows which Macs have not followed | Two Macs have records |
| `moved`, with the `id`, `name` and `host` of a fourth Mac | A line `takes` is there, and the records have moved on from New | Follows, as [Third does](#the-others-follow) | Stops as for two Macs with records. [See there](#if-the-records-have-moved-on) |
| `gave_up` | It is written | Takes the records back | The move is settled |
| `waiting`, with `copy` | New has the whole, checked copy, and nothing else about this move | Says `given` again | The move is settled |
| `unknown` | None of these: New has no copy, or an unfinished one | Says `given` again, and New fetches the copy anew | The move is settled |

**New deletes a copy only on `over` or `taken_back`, and only as long as it has not written `takes`.** On `over` without `"undone":true` it can have the only copy with the newest rows, so then:

| The copy on New | On `over` without `"undone":true` |
|---|---|
| Whole, and not the trial's | Stays. The menu names it, and only the user deletes it: no start, no new move and no tidying does |
| The trial's, or files of its list are missing | Goes |
| `offer.json`, the list or `ready.json` cannot be read, or `trial` is missing | Stays, because nobody knows. **It is never taken either**: for that it has to be known that the copy decides and is whole |

- **New does the same on `"undone":false` and without the field, and writes down which one it was** (`told` in `mac.json`). They say different things to the user: Old went back, or it has no note of the move.
- **New first writes down what Old has said, and then deletes.** A start that finds it written and the copy still there finishes the deleting. `offer.json` goes last, so what is left still says which move it belongs to. Without a readable `offer.json` nobody knows that, and the copy stays also on `"undone":true`.
- **So a whole copy stays** if Old was restored from a backup from before the move, if what came back on Old is not known to be what was copied, and also if Old's app stopped after New had checked the copy and before the line `gives`. Then Old has written nothing about the move. A copy that has all its files and is not checked yet stays as well.
- "Not approved", `unknown`, another answer and silence delete nothing.
- A copy that `promised` names is never deleted as one of the trial.

That is the same for a New that has left. New asks when it starts, and at each new connection. It also asks if the link did not break and it has heard nothing for a minute.

### The others follow

Third asks `where` after each `hello`, and when a call was refused with `moving`. Before `done` it hears `moving`, and afterwards where the records are.
**It believes this because it comes from the Mac that it has joined**, whose key it checks at each connection. It writes New into `records`, and the id of Old into `before`. Its own old records stay as they are. Then it connects. There is no number to compare and no click, and New knows it from the list.

If Third was off until Old was gone, the user joins it to New, with the number, as a new Mac.

### The numbers of calls after a move

- **New answers for the numbers that Old gave out.** A program on a joined Mac still names Old in `between`. For `ask`, `got` and `stop` the app lets an id through that is in `before`. **Never for `call`**: a new call has to know its Mac.
- New takes the rows into its own open `calls.db`, in one transaction that can be repeated: the key is the Mac and the number. Where both have a number, the row that still has its answer stays, and `never` never replaces a row that says that something ran.
  `arrived` becomes `never`, and `started` becomes `unknown`. What belongs to a process of the other Mac is emptied.
- **The numbers count as whole only from now on**, by New's own clock. A number that is known gets its answer. An older one that is not known gets `unknown`, never `never`.
- **After taking the records back, going on alone, or a choice between two Macs, it is the same:** the numbers of the Mac that goes on count as whole only from then on, and it takes the id of the other one into `before`. What ran on the other one is not known there, so the answer is `unknown`. **It is never `never`**, or a call would run twice.
- `millryte call <number>` on New looks for the calls that New made as a joined Mac in its own `calls.db`. The launcher there gives out again [what was read and never arrived](#what-was-read-and-never-arrived).

### Leaving, and taking the records back

- **On Old there is no "Leave" after a move.** It is refused, and the reason is said: its folder of old records is stale. The last line says so, and so does the mark in that folder, **of whatever id**: it holds also after Old has joined another Mac, when `mac.json` is lost, and after a new key in the middle of a move. Only going back before `given` puts a marked folder in its place. No text of Millryte tells how to put that folder back.
- **While New can be reached, the way back is a move**, from New to Old. It is allowed with a tool that does not start.
- **If New is broken or lost**, Old offers "Use the Copy on This Mac…", once New could not be reached for ten minutes. The question says since when, that a Mac that sleeps is not broken, that what was written on New since then is not in this copy, and that both Macs stop if New comes back, until the user has chosen one.
- **Taking back goes in this order:** Old writes `taking_back`. From then on `how` hears `taken_back`, and `given` is never said again. Then it takes out the mark, puts its folders back, and writes `records` with the move in `taken_back`. After a stop anywhere in between, the next start goes on. Then it looks for New.
- **While that is not settled, no new move starts**, on neither of the two Macs once it knows. It is settled when the other Mac has said that it does not have the records, or when one of them has stepped down.
- **If the other Mac is broken for good, the user can say so** in a question of its own. That allows new moves, and nothing else: the note stays, this Mac goes on looking, and the question says that both Macs stop if the other one comes back after all.
- **A move that was settled can open again.** A Mac that stepped down can go on alone later. When it says `two` about a move that has a line `takes` or stands in `taken_back` here, this Mac stops as well, and the user chooses again.
- The list of approved Macs always comes from the Mac that has the records. If Old takes them back, a Mac that was removed on New meanwhile is on Old's list again, and the text says to look at it.

### Two Macs have records

This can happen only after Old took the records back and New is not gone after all. They notice it when they meet: New says `taking` or `done`, and Old says `taken_back`. **Neither steps down by itself, and the user chooses.**

**Both stop, each by itself, in this order:**

1. If it is still in the middle of [step 8 or 9](#the-steps), it finishes both first, and starts no tool.
2. It writes `stopping`. Then it refuses new calls and ends the running ones, stops its tools and takes the update lock alone, as for [a change of role](#what-each-mac-knows-about-itself).
3. **It looks who has a store open, until nobody has.** An agent process or an old program can. The menu names it and its session and asks to close it, because Millryte ends no session. If the app is closed meanwhile, it begins here again at the next start, before any tool starts.
4. Only now, still under that lock, it counts: for each tool the number of rows, the time of the last change, and the SHA-256 of the store. That goes to a file. Whoever had a store open can have written until then, so no number is shown before.
5. It writes the role `stopped`. From here on nothing is read or written there, also while the app is not running. Third hears `moving`.

They tell each other how far they are, at each connection and every ten seconds until both have stopped. The answer has the same form:

```json
{"move":{"id":"…","two":{"stopped":false,"waits_for":[{"program":"floor","session":"Bakery"}]}}}
```

With `"stopped":true` there are the numbers instead. If a store could not be counted, it says so, and the choice works all the same.

**The user chooses once both have stopped.** The menu on both Macs says why nothing works and what to do: "Two Macs have records: Studio and Tower. Nothing can be read or written until you choose one. The records of the other one are kept in a folder." Below it are both names with their numbers, **so the choice opens no records**.
Until both have stopped, it says instead what is waited for, and on which Mac.

- **Old decides, wherever the click was.** A click on New goes to Old as `{"move":{"id","pick":{"keep":"<id of a Mac>"}}}`. The first one that Old has written into `keep` counts, and the answer to each later one names that. If New cannot reach Old, it says so, and nothing is chosen.
- **The Mac that steps down does all of it first, and only then does the other go on:**
  1. It writes `keep`, New too, once it has heard `picked`. So each start knows that it was stepping down, and goes on with it.
  2. It sets its records aside, whole, **with the same mark in `about.json`** as in step 3 of a move. So "Leave" can never bring them back unnoticed.
  3. **Now it compares** the SHA-256 of the stores with those that it counted, as in step 4 of a move. If one differs, a program that knows nothing of `mac.json` has written there. Then it takes out the mark, puts the folders back and empties `keep`, both count again, and the user is asked again.
  4. It writes `joined` with `stepped_down`, and says so.

| The user keeps | In this order |
|---|---|
| New | Old writes `keep` and steps down. Then it says `{"move":{"id","picked":{"keep"}}}`, and New writes `records` |
| Old | Old writes `keep` and says `picked`. New steps down and answers `{"picked":{"stepped_down":true}}`, or `{"picked":{"changed":true}}` if a store differs. Then Old writes `records` |

**The other Mac can be away when the user chooses, or go away just then.** Both have stopped by then, or there is nothing to choose:

| Clicked on | The user keeps | What holds while the other one is away |
|---|---|---|
| Old | New | Old steps down. New stays stopped, and goes on when it hears that |
| Old | Old | **Old stays stopped until New has said that it stepped down.** The menu says: "Waiting for Studio. Turn it on." |
| New | Either | Nothing is chosen, and both stay stopped. The menu names Old as the Mac to turn on |

- **There is no earlier moment that is safe.** That New has said it stopped is not enough, because its user may have let it go on alone since, by the next point.
- **If the other Mac never comes back**, the one that is there can go on alone, **also one that has stepped down**. Otherwise nobody would have the records for good. It is offered only once the other one could not be reached for ten minutes, with a question of its own: "Tower may still have newer records. What is written on the two Macs from now on is never put together. If Tower comes back, you have to choose
  again, and the records of the other Mac are then only in a folder. Use the records on this Mac?"
- **Going on alone always takes the way of [taking back](#leaving-and-taking-the-records-back)**, from `stopped` too, and whatever a step down that was cut off has left: `taking_back` first, then the mark out and each folder that was set aside back in its place, and only then `records`, with the move in `taken_back`. So the Mac finds its own records, and never a placeholder.
- **A Mac that went on alone never steps down for a choice from before**, because it can have new records since. It is one that hears `picked` and has the role `records`, and it answers with `{"picked":{"went_on":true}}`. If the other one has stepped down and is still so, there is only one with records, and nothing is left to choose. Otherwise both begin again with stopping, and `keep` is empty.
- **A choice that was written down stays**, over every restart, until it is carried out or both begin again. Old says `picked` at each connection, and a Mac that hears it again gives the same answer again.
- A Third that had followed to New joins Old again with the number, if the user keeps Old: New is not the Mac with the records any more, and says so.

#### If the records have moved on

New does not know that Old took the records back, and can have given its own to a fourth Mac meanwhile. Then it says `moved`, and Old stops as above. Old has no connection to the fourth Mac, so nothing is chosen between the two. The menu on Old names that Mac and offers two things: to join it, with the number, which sets Old's records aside with the mark, or to go on alone, with the question above.

**It is the same the other way round.** After "gone for good" Old can have given its records to a fourth Mac, and then New comes back. `taken_back` stays on Old also with the role `joined`, so Old answers `moved` and names that Mac, and New stops and is offered the same two things.

*Test.* Kill either app at every write, and cut the link before and after each line, in every combination. After both have started again, exactly one Mac has the records, with all rows, and at no moment did two, but for taking them back. The same with the sync in step 6 failing after the file was renamed, and with the older file back at the next start: New was never told.
For two Macs with records: opposite clicks at once, a click while the other one is away, one that comes back after the other went on alone, and one that never comes back. With `stopped` and the app closed, no command, agent tool or older agent process opens a store, on either Mac, if its tool looks at `mac.json`. An old agent process that holds a store is named, and what it writes meanwhile is in the numbers. A program that writes after `stopped`, also while the folders are being set aside, is found when the choice is carried out. **Kill a Mac at each step of stepping down, then let it go on alone: it has all its own rows, and no placeholder.** Say that the other Mac is gone, let it come back: both stop. Let a Mac that stepped down go on alone, and the other one come back: both stop. New hears of two Macs in the middle of step 8: all four folders are its own before it counts.
Restart New after step 9, before and after Old has heard `done`, with new rows on New: they stay. And by itself, without a line: a Mac with the role `records`, and one with `stopped`, refuses an `offer` and a `given`. Kill a Mac at each step of taking back and of stepping down, then click "Leave": never two. Leave New before `takes`, with Old broken before and after step 6: the copy is still there, and its place is named. Then start Old again, with `given` on its disk: once while New is leaving, and Old hears `{"given":false}` and has its records back without a question; and once after New has left, and Old has them back after the question. Let `given` arrive while the question on New is open: `takes` or `gave_up` is written, never both. A call that ran on New is asked for on Old after taking back: `unknown`.
Let a call answer with a text that is found nowhere else. After `done`, also with a stop between `done` and the deleting, no file below `~/.millryte` on Old has it. After `undone`, only Old's own `calls.db` may have it.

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
| Until New has said that it still has the copy | 60 seconds | DEV-2006 |
| How long New listens for Old before a move | 2 minutes | DEV-2006 |
| Lines about a move at once, of one Mac and of all together | 16 and 64 | DEV-2006 |
| Until Old may take the records back, or a stopped Mac may go on alone | 10 minutes without the other one | DEV-2006 |
| The line of an exchange | 1 MB | DEV-1995 |
| Streams of one Mac at once, and of all together | 512, and 1,536. The next one is refused as `unavailable` | DEV-1995 |
| [Calls at once, and outputs that are kept](#what-is-kept-of-an-output) | 200 and 50 for one Mac, 512 MB. In a week of real use on one Mac, 5,825 calls said 18 MB together, half of them less than 0.7 KB, and the largest 1.6 MB | DEV-2097 |
| The files of one call, or of one answer | 64 MB together, and 1,000 files | DEV-1996 |
| The files of all calls of one Mac at once, with 64 MB for each export | 512 MB | DEV-1996 |
| Until files that are on their way are given up | 30 seconds without a byte, 15 minutes for all | DEV-1996 |
| Until what a page sends with a change is given up | 30 seconds without a byte, 2 minutes for all. 4 MB at 0.6 Mbit/s take about one | DEV-1998 |
| The answer to a notice, and the first new try | 60 seconds, 5 seconds | DEV-1997 |
| Another Mac, for a list or a state | 2 seconds | DEV-1997 |
| Allele on its own Mac: for a list or a state, for its hello and the state before a notice, for the notice | 1.5, 5 and 45 seconds | DEV-1997 |

The 45 seconds for an agent tool are not among them. They come from [the MCP process](tool-agreement.md#the-mcp-process).

## Limits

- **Agents run as the user, on every Mac.** An agent on a joined Mac can do there what an agent on the Mac with the records can do with these commands, except sign off while that Mac may not. It can
  say a wrong project or session, as today. It cannot say a wrong Mac.
- **A joined Mac that is lost or taken over** can use the lists until it is removed. Removing it holds from the next call on. A call that was already noted runs to its end.
- **Joining means trusting the Mac with the records.** The texts of its introductions, the descriptions of its agent tools and all outputs reach the agents on the joined Mac as they are. Whoever controls that Mac can tell those agents
  anything, and so influence what they do. Join only a Mac that you trust as much as your own.
- **What was read on a joined Mac stays there** after it is removed: pages in the browser, outputs in a session, exported files.
- **A tool that is older than this agreement and started by its full path** does not look at `mac.json`. On a joined Mac it would make a new, empty store. The tools in the app do look.
- **A call whose end is not known** has to be looked up by the agent. Only a tool could undo it.
- **A question in Drafting Desk whose reference has a `/` or a `\` in it, or is `.` or `..`,** can be answered on the page of the Mac with the records only. Drafting Desk takes any text as a reference, and [the rule for a path](#what-a-page-request-may-say)
  refuses these from another Mac.
- **If the Mac with the records is off, nothing works** on the joined ones. That is chosen (R-15).
- Results of commands and agent tools are on the disk of the Mac with the records for 24 hours, readable by its user only. Those of pages are never there.
- **A copy of `calls.db` that is less than five minutes old** counts as whole when it is put back. A call made after the copy can then be answered with `never` although it ran.
- **While the records move, nobody has them for a moment**: after Old has given them away, and before New has heard it. If the link breaks just there, it lasts until the two reach each other. Nothing is lost.
- **If Old breaks for good just after giving the records away**, and New has not heard it, New has a whole, checked copy and nobody to ask. It never deletes that by itself, and the menu says where it is: `~/.millryte/incoming/`. The window is one message, unless the link broke just there.
- **A tool from before `mac.json`, started by its full path**, does not look at the role `stopped` either, and can write to the store then. That is found only when the choice is carried out.
- **Old cannot see whether a silent New is alive.** So taking the records back can make two Macs with records, and if they never meet again, neither can know.
- **A backup of a whole Mac from before the move**, put back on Old with its `mac.json`, its records and its key, is a second Mac with records. Millryte notices it only when the two meet.

- **If `moves.json` is lost or older, and an older `mac.json` is put back as well**, nothing on that Mac says any more that its records have moved. The mark in the folder of old records is what is left.

## Changing this agreement

[What is a small difference](#4-versions) needs no new number: write it here, and change both sides in one release. Anything else raises `link`, here first. The version before
stays spoken, and `oldest` follows one release later. A new command, argument or page change needs its line in [the lists](#7-the-fixed-lists), or its reason
for being left off.
