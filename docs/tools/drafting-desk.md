# Drafting Desk: what it does, and what must change

Checked against version 0.8.0, commit `30611a5`. Parts refer to [the agreement](../tool-agreement.md).

## Already right

| What | Where | Part |
|---|---|---|
| Listens on `127.0.0.1` only | `crates/server/src/lib.rs:178` | 1 |
| Refuses a `Host` it was not given, whole-string match | `crates/server/src/lib.rs:198`, `:216` | 1 |
| Every `POST` needs its own `Origin` and JSON | `crates/server/src/lib.rs:222-243` | 1 |
| All nine changes on the page need the sign-in. The only other `POST` trades the link | `crates/server/src/lib.rs:142-165`, `:255` | 1 |
| The token is random, in memory, and spent on first use | `crates/server/src/lib.rs:76`, `:469-487` | 7 |
| The cookie is `HttpOnly`, `SameSite=Strict`, for one host | `crates/server/src/lib.rs:503` | 7 |
| The link goes to a terminal only | `crates/cli/src/main.rs:1751`, `:1767-1795` | 7, 8 |
| The page takes the token out of the address bar | `web/app/composables/useDesk.ts:42`, `web/app/utils/desk.ts:96` | 7 |
| Contacts no other tool, no GitHub and no Allele. The browser opener is the only program it starts | `crates/cli/src/main.rs:1779` | 5 |
| Figures are in the store, so a backup of the store is complete | `crates/store/src/schema.rs:202` | 5 |
| The store can be moved with a variable | `crates/cli/src/main.rs:755-761` | 5 |

## Must change

| # | Change | Where | Part |
|---|---|---|---|
| 1 | **Refuse a newer store.** `migrate` runs every step and sets the number back to 9 whatever it finds. Read `user_version` first, and add an error for it | `crates/store/src/schema.rs:374-454`, `:453`; `crates/store/src/error.rs:4` | 6 |
| 2 | Do that before the journal mode is set, which is a write | `crates/store/src/lib.rs:66`, `:73` | 6 |
| 3 | Write nothing when the version is already right. Today every command runs every step and writes the number | `crates/store/src/schema.rs:374-454` | 6 |
| 4 | Upgrade in one transaction that takes the write lock first and reads the number again. Today two programs can upgrade at once. The steps hold their own `BEGIN`/`COMMIT`, which have to go | `crates/store/src/schema.rs:374-454`, `:370` | 6 |
| 5 | Add `serve --from-app`: the start line, the later lines, and the exit codes | `crates/cli/src/main.rs:192-207`, `:986-991`, `:1735-1798` | Start line |
| 6 | Serve two listeners that are handed over, in place of its own bind | `crates/server/src/lib.rs:173-188` | 1 |
| 7 | Accept `drafting-desk.localhost:<port>`. With the app, redirect reads at a loopback name and refuse changes there. `Config` and `AppState` need the address and the mode | `crates/server/src/lib.rs:48-73`, `:192-202`, `:204-243` | 1 |
| 8 | End when standard input ends. There is no graceful stop at all today | `crates/server/src/lib.rs:186` | 2 |
| 9 | Add `GET /health`. Today the path falls through to the page | `crates/server/src/lib.rs:137-168`; fallback `:166` | 3 |
| 10 | Read the version from the store there. `/api/about` gives the built-in number, and an address that is always `127.0.0.1` | `crates/server/src/lib.rs:459`, `:460` | 3 |
| 11 | Add `POST /use`, and report typing and clicking from the page. Its timers are not use, on any page; the two named are examples | `crates/server/src/lib.rs:137-168`; timers in `web/app/pages/index.vue:31`, `web/app/pages/sessions/[slug].vue:74` | 3 |
| 12 | Refuse changes with `503` while `changes` is false. The page keeps what was typed and says so | `crates/server/src/lib.rs:204-243` | Start line |
| 13 | Make a token for each `open`, for 60 seconds. Today there is one, made at the start | `crates/server/src/lib.rs:69-70`, `:134`; `crates/cli/src/main.rs:1744-1747` | 7 |
| 14 | Send the link to the app over XPC. With the app, never print it or open a browser | `crates/cli/src/main.rs:1760-1796` | 7 |
| 15 | `inbox --wait`: close the store and let go of the lock between looks, then check the version and the journal. Today one open store is used for the whole wait | `crates/cli/src/main.rs:1000`, `:1284-1322`; sleep `:1320` | 4 |
| 16 | Set close-on-exec on the lock file at the start | `crates/cli/src/main.rs:1800` | 4 |
| 17 | Safe mode: refuse the default store, also when given with `--db`, and never open a browser | `crates/cli/src/main.rs:755-761`, `:984`, `:1773-1780` | 5 |
| 18 | Correct the sentences that say to restart `serve` for a new link. With the app it is Open | `crates/server/src/lib.rs:219`, `:483`, `:521` | 7 |

**Counts for `/health`:** `sessions`, `requirements`, `sheets`, `decisions`, `confirmations`, `messages`.

## Watch for

- **A store's number can be too low.** Versions before change 1 set it back. The steps check for what they add, and that
  must stay, so upgrading from any lower number still works (`crates/store/src/schema.rs:442-452`).
- **`inbox --wait` writes**, because it records that somebody is listening (`crates/cli/src/main.rs:1306`). So it needs the
  lock for each look, not only when it finds something.
- **`--hostname` accepts any plain name**, `drafting-desk.localhost` included, but then expects `https` and no port
  (`crates/server/src/lib.rs:195`). The tool's own address is a separate setting.
- **Pull request 3** (`serve --open`) is replaced by part 7 (D-35). Closing it is the user's call.
- Tests that name the present rules: `crates/server/tests/trust.rs:175`, `:247`, `:317`, `:678`.
