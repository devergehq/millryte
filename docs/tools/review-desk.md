# Review Desk: what it does, and what must change

Checked against commit `7bc4106`. Parts refer to [the agreement](../tool-agreement.md).

## Already right

| What | Where | Part |
|---|---|---|
| Listens on `127.0.0.1` only | `crates/server/src/lib.rs:156-163` | 1 |
| Refuses a `Host` it was not given, and a wrong `Origin`. Writes must be JSON | `crates/server/src/guard.rs:127-199` | 1 |
| Six of its 21 changes need the sign-in | `crates/server/src/route.rs:236-246`; checked at `crates/server/src/api.rs:138-145` | 1 |
| The token is random, in memory, and spent on first use | `crates/server/src/developer.rs:79`, `:126-149` | 7 |
| The cookie is `HttpOnly`, `SameSite=Strict`, for one host | `crates/server/src/developer.rs:168` | 7 |
| The link goes to a terminal only, and never into JSON | `crates/cli/src/commands/serve.rs:68-82` | 7, 8 |
| Refuses a newer store before it writes anything | `crates/store/src/migrations.rs:2218-2225` | 6 |
| Upgrades under the write lock, reading the number again | `crates/store/src/migrations.rs:2243-2272` | 6 |
| Has a health answer that reads the version from the store | `crates/server/src/api.rs:238-251` | 3 |
| Can run with no Allele: no thread is started without a socket | `crates/server/src/allele.rs:142`; `crates/server/src/handover.rs:176-177` | 5 |
| Has no command that waits. `post` is the longest, with its write to GitHub stopped after 60 seconds | `crates/harvest/src/gh.rs:62` | 4 |
| The store can be moved with a variable | `crates/store/src/path.rs:23-28` | 5 |

## Must change

| # | Change | Where | Part |
|---|---|---|---|
| 1 | **Every change needs the sign-in.** Add the 15 below. Better: make it the rule for everything that is not a read, with `SignIn` and `POST /use` as the only exceptions, so a new one cannot be missed | `crates/server/src/route.rs:236-246`; `crates/server/src/api.rs:138-145` | 1 |
| 2 | Mark the same 15 in the contract, and turn round the test that says they stay open | `contract/openapi.yaml:55`, `:1546`; `crates/server/tests/developer.rs:281`, `:364` | 1 |
| 3 | Show a refused change on the page for those 15, and keep what was typed | `web/app/data/api.ts` | 1 |
| 4 | Add `serve --from-app`: the start line, the later lines, and the exit codes | `crates/cli/src/commands/serve.rs:32-65`, `:84-136` | Start line |
| 5 | Serve two listeners that are handed over. `Server` holds one, and one bound address that the guard uses | `crates/server/src/lib.rs:126-130`, `:139-188`, `:333-368` | 1 |
| 6 | Accept `review-desk.localhost:<port>`. With the app, redirect reads at a loopback name and refuse changes there | `crates/server/src/guard.rs:69-113`, `:127-146` | 1 |
| 7 | Require an `Origin` on a change made with the app. Today a missing one passes | `crates/server/src/guard.rs:153-163` | 1 |
| 8 | End when standard input ends. In production it waits on something that never comes; the test handle already has a way to stop | `crates/server/src/lib.rs:269-280`, `:278`, `:362-367` | 2 |
| 9 | Stop the handover thread then too, and do not wait for a slow Allele longer than the 3 seconds | `crates/server/src/lib.rs:270`; `crates/server/src/handover.rs:192-207` | 2 |
| 10 | Add `GET /health` at the root, in the agreed shape. Keep `/api/v1/health` as it is. Today the root path falls through to the page | `crates/server/src/lib.rs:439`, `:516`; `crates/server/src/route.rs:370` | 3 |
| 11 | Add `POST /use`, and report typing and clicking from the page. Its timers are not use | `crates/server/src/lib.rs:407`; timers in `web/app/components/PostingWatch.vue:240`, `web/app/components/ConversationPanel.vue:187`, `web/app/components/SessionStrip.vue:69` | 3 |
| 12 | While `changes` is false, refuse changes with `503` **and pause the handover**, which prompts sessions and writes to the store with nobody asking | `crates/server/src/api.rs:112-153`; `crates/server/src/handover.rs:210-234`, `:281-291` | Start line |
| 13 | Make a token for each `open`, for 60 seconds. Today there is one, made at the start | `crates/server/src/developer.rs:97-113`; `crates/server/src/lib.rs:170-176` | 7 |
| 14 | Send the link to the app over XPC. With the app, never print it | `crates/cli/src/commands/serve.rs:68-82`, `:128` | 7 |
| 15 | Set close-on-exec on the lock file at the start. **This tool needs it most**: it runs `gh` and `git`, and git can leave a process behind | `crates/cli/src/main.rs:38`; `crates/harvest/src/gh.rs:174`; `crates/cli/src/assets.rs:117` | 4 |
| 16 | Safe mode: no Allele, for reading, prompting or checking a go-ahead. Refuse `--allele-socket` | `crates/server/src/allele.rs:154`, `:167`; `crates/cli/src/commands/serve.rs:87-91`; `crates/cli/src/commands/post.rs:88` | 5 |
| 17 | Safe mode: refuse `post` first thing, before an attempt is recorded. Refuse again at the two places that write to GitHub, so a later caller cannot get past | `crates/cli/src/commands/post.rs:70`, `:137`; `crates/harvest/src/gh.rs:102`; `crates/cli/src/assets.rs:39` | 5 |
| 18 | Safe mode: refuse the default store | `crates/store/src/path.rs:23-28` | 5 |
| 19 | Name the tool, both numbers and "nothing was changed" in the refusal of a newer store | `crates/store/src/error.rs:278-280` | 6 |
| 20 | Correct the sentences that say to run `serve` for a new link. With the app it is Open | `crates/server/src/api.rs:141-144`, `:191-194` | 7 |

**The 15 changes that need no sign-in today** (`crates/server/src/route.rs:265-331`):

| About | Operations |
|---|---|
| A review | `StartReview`, `DeleteReview`, `FoldRound` |
| Its session | `AskSession`, `RequestFreshSession` |
| Findings | `SetFindingDisposition`, `DecideFinding`, `AddFinding`, `DismissSuggestion` |
| The draft | `SaveDraft`, `RequestNitTicket` |
| Rules | `PromoteRule`, `DismissRule`, `RetireRule`, `DeferRule` |

The six that do: `ConfirmBrief`, `ApproveDraft`, `TicketRestAndApprove`, `SendBackDraft`, `DismissReview`, `RestoreReview`.

**Counts for `/health`:** `reviews`, `findings`, `briefs`, `drafts`, `rules`, `review_messages`.

## Watch for

- **Its server reads GitHub only when a page asks to start a review** (`crates/server/src/api.rs:1019`), so a trial that
  asks for nothing contacts nothing. `harvest` and `round` read when run (`crates/cli/src/commands/harvest.rs:71`,
  `crates/cli/src/commands/round.rs:69`), which safe mode allows.
- **Evidence files are outside the store**, at the folder each run recorded
  (`crates/store/src/entities/evidence_run.rs:393`). A copy of the store points at the real files. Nothing in Review Desk
  deletes them, and that must stay so.
- **`db version` upgrades the store it looks at** (`crates/cli/src/commands/db.rs:29`). The app must not use it to read a
  version.
- **`--hostname` expects `https`** (`crates/server/src/hostname.rs:154`), so it cannot stand in for the tool's own address.
- `post` can hold the shared lock for over a minute. The updater then gives up after 30 seconds and tries again later.
- The evidence page's answers carry their own security header (`crates/server/src/lib.rs:464-467`). Keep it.
