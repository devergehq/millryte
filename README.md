# Millryte

A small Mac app that runs a set of local developer tools and keeps them up to date. You say it "millwright": the person
who installs a factory's machines and keeps them running.

**It is young software.** Before an update changes a tool's data, Millryte keeps a copy of it. Keep backups of your own too.

## Install it

You need a Mac with an Apple chip and macOS 14.4 or later.

1. Download `Millryte-v….zip` from the [newest release](https://github.com/devergehq/millryte/releases/latest) and open it. You get the app
   Millryte.
2. In the Finder, drag Millryte into your Applications folder.
3. Open it there. macOS says that it was downloaded from the internet and asks whether to open it. Then its millstone is in the menu bar.
4. macOS may say that Millryte can run in the background. That is how it starts at login.
5. Click a tool in the menu. It opens in your browser, already signed in.

From then on, a new version waits in the menu, and is installed when you click it. To look for one now, choose **Check for updates…**.

**If the tools were installed before:** quit the old ones first. Millryte uses the same data and the same ports. A newer tool changes the
data to its own form, and an older one cannot read it any more. So make a copy of the folders [below](#where-your-data-is) before you start,
and remove the old commands: they would find data that they cannot read.

### Commands and coding agents

The app does not put its commands on your PATH. Once it has run, these lines put them into `~/.local/bin`:

```
mkdir -p ~/.local/bin
for c in millryte drafting-desk review-desk floor rulebook; do ln -s ~/.millryte/launcher ~/.local/bin/$c; done
```

`ln` says "File exists" if an old command is there, and leaves it. Remove that one and run the lines again. macOS does not look in
`~/.local/bin` by itself. If yours does not yet, add it and open a new terminal:

```
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
```

Then look whether each command is the new one. This has to show `.millryte/launcher` five times:

```
for c in millryte drafting-desk review-desk floor rulebook; do readlink "$(which $c)"; done
```

Review Desk also needs GitHub's own command, [`gh`](https://cli.github.com), signed in.

One connection gives an agent the tools' own MCP tools. For Claude Code:

```
claude mcp add --scope user millryte -- ~/.local/bin/millryte mcp
```

### Several Macs

Agents on several Macs can work on the same records. One Mac keeps them, here called Studio, and the others join it, such as a MacBook.
All need Millryte and have to be in the same home network.

1. On the Studio, choose **Other Macs**, **Let Another Mac Join**. The menu then shows the name to enter, for 10 minutes.
2. On the MacBook, choose **Other Macs**, **Join Another Mac…**, and enter that name. If macOS asks about the local network, allow it.
3. Both show six digits. Only if they are the same, choose **Same Number…** on the MacBook and **Approve…** on the Studio.

The commands, the agent tools and the four pages on the MacBook then use the Studio's records. **The MacBook's own are set aside, unchanged,
and come back when it leaves.** It may not sign off until you allow it on the Studio: **Other Macs**, its name, **Let It Sign Off…**.

While the Studio sleeps or is off, the MacBook cannot use the tools, and its menu says "Cannot reach Studio". It connects again by itself.

### Where your data is

Your data is kept on your Mac, or on the one that it has joined. Review Desk works with GitHub, and posts a review there only after you have
approved it. Millryte itself only asks GitHub for new versions, and [says nothing about you](docs/app.md#finding-a-new-version).

| Folder | What is in it |
|---|---|
| `~/.drafting-desk`, `~/.review-desk`, `~/.floor`, `~/.rulebook` | The data of each tool |
| `~/.millryte` | Millryte's own files, its logs, and the copies from before updates |

### Remove it

```
/Applications/Millryte.app/Contents/MacOS/Millryte --unregister
```

That stops Millryte and its start at login. Then move the app to the Trash. If you set up the commands and Claude Code, take those out too:

```
for c in millryte drafting-desk review-desk floor rulebook; do rm ~/.local/bin/$c; done
claude mcp remove --scope user millryte
```

Your data stays until you delete the folders above.

## What it does

- Starts its tools at login, watches them, and restarts one that crashes.
- Opens each tool in your browser, already signed in.
- Opens them at a [host name of your own](docs/custom-hosts.md), if you like. `localhost` always works.
- Updates all of them together, and goes back if a new version does not work.
- Gives coding agents the same commands, whichever version is installed.

How it works is in [docs/app.md](docs/app.md). The tools:

| Tool | What it is for |
|---|---|
| [Drafting Desk](https://github.com/devergehq/drafting-desk) | Designing a change before it is built |
| [Review Desk](https://github.com/devergehq/review-desk) | Reviewing pull requests with agents |
| [The Floor](https://github.com/devergehq/floor) | A message board that agents share |
| [The rulebook](https://github.com/devergehq/rulebook) | Rules agents follow, which only a person can make active |

Each tool keeps its own repository. This one holds the app, and [the list](resources/tools.json) of tool
versions that belong together. A release [builds exactly those](docs/app.md#making-a-release).

## Building it yourself

You need a Mac and [Rust](https://rustup.rs). You do not need our signing certificate:

```
cargo build
cargo test
cargo run --bin headless -- table.json
```

`headless` is the app without its menu. It runs the tools that your own `table.json` names, on ports of your own:
[Trying a tool against the app](docs/app.md#trying-a-tool-against-the-app) has an example. A few tests need the certificate.
`cargo test` leaves them out.

**The menu-bar app itself runs only when we have signed it.** It hands out sign-ins, so the app and its tools both check that
signature. You can still put a bundle together with `SIGN_ID=- scripts/bundle-mac.sh --real`, but it ends at its start and says so.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). A first contribution needs the [contributor licence agreement](CLA.md).

## Licence

Copyright © 2026 Deverge Consulting Pty Ltd and contributors, under the [Apache License 2.0](LICENSE). The contributor
agreement keeps the option of offering other licences later.
