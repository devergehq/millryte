# The rulebook: what it does, and what must change

Checked against version 0.1.3, commit `a32ad41`. Parts refer to [the agreement](../tool-agreement.md).

## Already right

| What | Where | Part |
|---|---|---|
| Listens on `127.0.0.1` only | `src/serve.rs:20` | 1 |
| Refuses a `Host` it was not given. A `POST` needs its own `Origin` | `src/serve.rs:92-97`, `:108`, `:113` | 1 |
| Deciding needs the passphrase, held by one browser tab for 30 minutes | `src/serve.rs:11`, `:116-121` | 1 |
| Each decision is signed over the one before, and every reader checks | `src/store.rs:252-262`, `:499` | 6 |
| A passphrase can be set once, and never replaced | `src/owner.rs:49-63` | 7 |
| Refuses a newer store before it writes anything | `src/store.rs:155-159` | 6 |
| Upgrades in one transaction, under the write lock, reading the number again | `src/store.rs:160-167` | 6 |
| Has no command that waits | `src/main.rs:148-172` | 4 |
| The store can be moved with a variable | `src/store.rs:141-144` | 5 |
| The MCP server ends when its input does, and finishes the call it is answering | `src/mcp.rs:126-165` | 2 |
| The page never redraws an open form | `src/page.html:172` | 3 |

## Must change

| # | Change | Where | Part |
|---|---|---|---|
| 1 | **The first passphrase needs a one-time link.** Today whoever posts first chooses it. `/choose` must need the token from `#setup=`, spent only when a passphrase has been set | `src/serve.rs:114`; `src/owner.rs:49` | 7 |
| 2 | The page takes the token out of the address bar and sends it with the choice. Without one it says how to get the link, and shows no form | `src/page.html:70-83` | 7 |
| 3 | Without the app, print the set-up link to a terminal while there is no passphrase, and to nothing else | `src/serve.rs:22-26` | 8 |
| 4 | Send the set-up link to the app over XPC. When a passphrase exists, send the plain address and make no token | new; `src/owner.rs:38` says whether one exists | 7 |
| 5 | Add `serve --from-app`: the start line, the later lines, and the exit codes | `src/main.rs:120-127`, `:167` | Start line |
| 6 | Serve two listeners that are handed over. The loop takes one, one request at a time; a thread for each address feeding one channel keeps it that way | `src/serve.rs:19-41` | 1 |
| 7 | Set each accepted connection to blocking. The read timeout does not work on one that copied a non-blocking mode | `src/serve.rs:29-30` | 1 |
| 8 | Accept `rulebook.localhost:<port>`. With the app, redirect reads at a loopback name and refuse changes there | `src/serve.rs:92-97`, `:107-113` | 1 |
| 9 | Send response headers other than the fixed ones, for the redirect | `src/serve.rs:32-38`, `:88` | 1 |
| 10 | Require JSON on a `POST`. The page sends no content type today | `src/serve.rs:103`; `src/page.html:42` | 1 |
| 11 | End when standard input ends, after the request being answered | `src/serve.rs:28-40` | 2 |
| 12 | Add `GET /health` and `POST /use`, and report typing and clicking from the page. Its 4-second timer is not use | `src/serve.rs:107-138`; `src/page.html:173` | 3 |
| 13 | While `changes` is false, refuse `/choose` and `/decide` with `503`. The page keeps the draft. `/unlock` only reads | `src/serve.rs:114-136` | Start line |
| 14 | Set close-on-exec on the lock file at the start, **and clear it just before running the Floor**, with `MILLRYTE_LOCK_FD` passed on. Otherwise the Floor waits for an update that is waiting for the rulebook | `src/main.rs:132`; `src/store.rs:129-131` | 4 |
| 15 | Safe mode: never run the Floor. Refuse `--from-post` before anything is recorded | `src/store.rs:129`, `:361-365`, `:398-400` | 5 |
| 16 | Safe mode: refuse the default store | `src/store.rs:140-146` | 5 |
| 17 | Name both numbers and "nothing was changed" in the refusal of a newer store | `src/store.rs:157-159` | 6 |
| 18 | MCP: say that the tool list can change (`"tools": {"listChanged": true}`), so a session can be told after an update (D-36) | `src/mcp.rs:142` | D-36 |

**Counts for `/health`:** `rules`, `events`, and `active`: the rules in force, with their signatures checked. A version
that can no longer check them would show a lower `active`. Add `passphrase_set_at`, or `null`, so that the app can say when
it was set (D-37).

## Watch for

- **The passphrase already on this Mac must keep working.** Nothing here touches the `owner` row, and no command may clear
  it. Test with a store made by 0.1.3: unlock, decide, and both old decisions still check out.
- **Going back must keep every active rule** (D-37). Test: activate a rule on the new version, start the old one on the
  same store, and the rule is still in force.
- **Without `--from-app`, a browser tab that is already unlocked ends with the server.** That is today's behaviour, and an
  update does the same.
- **The Floor may refuse or be slow.** During an update it can wait up to 60 seconds. `propose` has recorded the rule by
  then and says that no reply was posted (`src/store.rs:396-403`). Keep that order.
- **This store is not in WAL mode.** Nothing in the agreement needs it to be. Changing it is a write, so it would have to
  come after the version check.
- Tests that set a passphrase without a link have to change: `tests/rulebook.rs:176`, `:225-227`, `:308`, `:333`, `:380`.
- The README's advice to choose a passphrase quickly no longer applies.
