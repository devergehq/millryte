# Millryte

A small Mac app that runs a set of local developer tools and keeps them up to date. You say it "millwright": the person
who installs a factory's machines and keeps them running.

**Status: being built.** There is nothing to install yet. How the app works is in [docs/app.md](docs/app.md).

## What it will do

- Start its tools at login, watch them, and restart one that crashes.
- Open each tool in your browser, already signed in.
- Open them at a [host name of your own](docs/custom-hosts.md), if you like. `localhost` always works.
- Update all of them together, and go back if a new version does not work.
- Give coding agents the same commands, whichever version is installed.

The tools it will run:

| Tool | What it is for |
|---|---|
| Drafting Desk | Designing a change before it is built |
| [Review Desk](https://github.com/devergehq/review-desk) | Reviewing pull requests with agents |
| The Floor | A message board that agents share |
| The rulebook | Rules agents follow, which only a person can make active |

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
