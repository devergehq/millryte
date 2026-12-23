# The app

How the menu-bar app is put together. What it agrees with the tools is in [tool-agreement.md](tool-agreement.md).

## The programs

| Program | What it is | In the bundle |
|---|---|---|
| `millryte-app` | The menu-bar app: `Contents/MacOS/Millryte` | Yes |
| `millryte` | The command: the state of every tool, and start, stop, restart | Yes |
| `headless` | The app without its menu, for tests and for trying a tool | No |
| `stand-in` | A small tool that follows the agreement, and misbehaves when told to | No |

## How macOS runs it

The bundle holds a launch agent, which the app registers with `SMAppService.agent` the first time it is opened. From then
on macOS starts it at login. It starts it again after a crash, and leaves it down after exit code 0, which is how Quit works.
Opened by hand, the app only asks macOS to start that job, and ends. So macOS is always watching the one that runs.

## Starting, watching and stopping a tool

One thread looks after each tool (`src/tool.rs`). The table of tools is `resources/millryte.json`.

| What happens | What the app does |
|---|---|
| The tool crashes, or fails three health checks | Starts it again after 1 second, then 2, 4 and 8 |
| Five failures in ten minutes | Stops trying, and says so in the menu until the user starts it |
| It exits with 64 or 78 | Does not try again, and shows the last line of its standard error |
| Another program has its port | After 15 seconds says so, with its name if a helper can find it, and keeps trying |
| The user stops it | Answers "not running" on its port, until it is started or the app starts again |

The table can name the version each tool must report. It names none yet, so any version counts as healthy. The release
build fills them in, and that comes with updates (DEV-1647).

The app never asks macOS about other programs itself. A question about one that is stuck in the kernel gets the one who asks
stuck too. `millryte port-holder <port>` asks, as a process of its own, and the app stops waiting for it after 3 seconds.

Every program is started in `src/spawn.rs`, and nowhere else: it is what keeps one tool's pipe and ports out of the next.

Logs are in `~/.millryte/logs`: `<tool>.log` is the tool's standard error, with the app's own lines about it between, and
`app.log` is the app's.

## The menu

`src/bin/app/layout.rs` says what is in the menu, `menu.rs` shows it, and `icon.rs` draws the icon. The menu and
`millryte status` are both made from one `Status`, so they cannot disagree. The command also gives the reasons.

## Opening a tool signed in

A click on a running tool asks it for a one-time link, and the app opens that through macOS. `src/links.rs` is the app's half
of [part 7 of the agreement](tool-agreement.md#7-the-sign-in-link).

- **Only the menu can ask.** The `millryte` command and the app's socket have no way to, and no log, status or error holds a
  link.
- **One page for each click.** A second click takes the place of the first, and a second link for one click is ignored.
- **No link within 10 seconds:** the plain page is opened, and the menu says "Opened without signing in. Try Open again"
  under the tool until a link works.
- **The app checks its own bundle first** (`src/seal.rs`), before it reads its table of tools or macOS registers it, and
  at every start. If any file was changed after signing, the table included, it ends and says so in `app.log`. If the table
  can no longer be read, it cannot find that log, and says so only in a terminal.

The app never changes a page that is already open. The browser decides which tab a link opens in.

## Test copies

Only the table that ships, in a bundle, makes the real app. With any other identifier, folder, port, program or setting, or
with the stand-in in a tool's place, it is a test copy. The menu then begins with "TEST COPY, not your real tools", as does
`millryte status`, and the menu bar has "TEST" beside the icon. The app works this out itself; there is nothing to set.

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
cargo fmt --check && cargo clippy --all-targets && cargo test
cargo test --test links -- --ignored --test-threads 4
scripts/check-launchd.sh
```

The second one has macOS run the app's link code under different signatures, with nothing on the screen. The third signs a
test app with an identifier of its own, has macOS run it, kills it, quits it, opens it again, changes it and removes it.
Both need a "Developer ID Application" certificate, so they do not run in CI. `scripts/bundle-mac.sh` makes the
bundle; the real identifier has to be asked for with `--real`, because opening that bundle adds it to your login items.

## Not built yet

Updates, the launcher, the MCP process and local names.
