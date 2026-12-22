# The Floor: what it does, and what must change

Checked against version 0.3.4, commit `d1fa0f0`. Parts refer to [the agreement](../tool-agreement.md).

## Already right

| What | Where | Part |
|---|---|---|
| Listens on `127.0.0.1` only | `src/serve.rs:9` | 1 |
| Refuses a `Host` it was not given. A `POST` needs its own `Origin` | `src/serve.rs:71-76`, `:84`, `:89` | 1 |
| Refuses a newer store | `src/store.rs:195-199` | 6 |
| Upgrades in one transaction, under the write lock, reading the number again | `src/store.rs:200-213` | 6 |
| Starts no other program, and contacts nothing | no `Command` in `src/` | 5 |
| The store can be moved with a variable | `src/store.rs:178-181` | 5 |
| The MCP server ends when its input does, and finishes the call it is answering | `src/mcp.rs:120-159` | 2 |
| The page does not redraw while a person is typing | `src/page.html:27` | 3 |

## Must change

| # | Change | Where | Part |
|---|---|---|---|
| 1 | **Add a sign-in**, as the desks have: a one-time link traded for an `HttpOnly`, `SameSite=Strict` cookie. There is none today, and any program on the Mac that sends the right `Origin` can close a thread | `src/serve.rs:69-94`; new `POST /sign-in` | 1, 7 |
| 2 | Close and reopen on the page need it. The commands `close` and `reopen` stay as they are | `src/serve.rs:90-91`; commands at `src/main.rs:206-207` | 1 |
| 3 | The page trades the link, takes it out of the address bar, and says when it is read-only | `src/page.html:15`, `:24-25` | 7 |
| 4 | Send response headers other than the fixed ones, for the cookie and the redirect | `src/serve.rs:19-25`, `:69` | 1 |
| 5 | Require JSON on a `POST`. The page sends no content type today | `src/serve.rs:82`; `src/page.html:15` | 1 |
| 6 | Without the app, print the link to a terminal, and say "read-only" elsewhere | `src/serve.rs:11-15` | 8 |
| 7 | Add `serve --from-app`: the start line, the later lines, and the exit codes | `src/main.rs:170-176`, `:221` | Start line |
| 8 | Serve two listeners that are handed over. The loop takes one, one request at a time; a thread for each address feeding one channel keeps it that way | `src/serve.rs:8-28` | 1 |
| 9 | Set each accepted connection to blocking. The read timeout does not work on one that copied a non-blocking mode | `src/serve.rs:17-18` | 1 |
| 10 | Accept `floor.localhost:<port>`. With the app, redirect reads at a loopback name and refuse changes there | `src/serve.rs:71-76`, `:83-86` | 1 |
| 11 | End when standard input ends, after the request being answered | `src/serve.rs:16-27` | 2 |
| 12 | Add `GET /health` and `POST /use`, and report typing and clicking from the page. Its 3-second timer is not use | `src/serve.rs:83-93`; `src/page.html:27` | 3 |
| 13 | Refuse changes with `503` while `changes` is false. The page keeps what was typed | `src/serve.rs:89-91` | Start line |
| 14 | Send the link to the app over XPC, with a new token for each `open` | new | 7 |
| 15 | `inbox --wait`: close the store and let go of the lock between looks, then check the version and the journal. Today one open store is used for the whole wait | `src/main.rs:202`, `:262-272` | 4 |
| 16 | `report --in`: the same. It sleeps for the whole period with the store open, then looks every 15 seconds | `src/main.rs:213`, `:280-289` | 4 |
| 17 | Set close-on-exec on the lock file at the start | `src/main.rs:181` | 4 |
| 18 | Check the version before the journal mode is set. Today a newer store that is not in WAL mode is changed and then refused | `src/store.rs:187-199` | 6 |
| 19 | Name both numbers and "nothing was changed" in the refusal. It says to run `cargo install`, which would overwrite the launcher | `src/store.rs:196-198` | 6 |
| 20 | Safe mode: refuse the default store | `src/store.rs:178-181` | 5 |
| 21 | MCP: say that the tool list can change (`"tools": {"listChanged": true}`), so a session can be told after an update (D-36) | `src/mcp.rs:136` | D-36 |

**Counts for `/health`:** `agents`, `topics`, `entries`.

## Watch for

- **A waiting command has to keep its place.** `inbox --wait` takes a turn number, and a newer wait ends the older one
  (`src/main.rs:264-269`, `src/store.rs:530-539`). Opening the store again between looks must keep the same turn.
- **The caller is worked out from the environment and the folder** (`src/store.rs:219-238`). The launcher and the MCP
  process must leave both alone, and a waiting command should work it out once.
- **An agent that is told "updated, start me again" must start the wait again.** Say so in `src/guide.md`.
- **The server is single-threaded**, so a connection that sends nothing holds up `/health` for the 2-second read timeout
  (`src/serve.rs:18`). The app's 5-second limit allows for one, not for three.
- **`--hostname` accepts `localhost` and `127.0.0.1`** (`src/serve.rs:31-43`). The desks and the rulebook refuse them.
  Use the same check.
- Requests are cut off at 64 KiB (`src/serve.rs:48`), which is enough for everything here.
- The test for the page has to sign in first: `tests/floor.rs:342`.
