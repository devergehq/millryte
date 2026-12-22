# Millryte

A small Mac app that runs a set of local developer tools and keeps them up to date. You say it "millwright": the person
who installs a factory's machines and keeps them running.

**Status: being built.** There is nothing to install yet. How the app works is in [docs/app.md](docs/app.md).

## What it will do

- Start its tools at login, watch them, and restart one that crashes.
- Open each tool in your browser, already signed in.
- Update all of them together, and go back if a new version does not work.
- Give coding agents the same commands, whichever version is installed.

The tools it will run:

| Tool | What it is for |
|---|---|
| Drafting Desk | Designing a change before it is built |
| [Review Desk](https://github.com/devergehq/review-desk) | Reviewing pull requests with agents |
| The Floor | A message board that agents share |
| The rulebook | Rules agents follow, which only a person can make active |

Each tool keeps its own repository. This one holds the app, and the list of tool versions that were tested together.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). A first contribution needs the [contributor licence agreement](CLA.md).

## Licence

Copyright © 2026 Deverge Consulting Pty Ltd and contributors, under the [Apache License 2.0](LICENSE). The contributor
agreement keeps the option of offering other licences later.
