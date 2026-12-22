<p align="center">
  <img src="crates/traziel-gpui/assets/brand/traziel-256.png" width="96" height="96" alt="" />
</p>

<h1 align="center">Traziel</h1>

<p align="center">
  <strong>A GUI for your coding agents.</strong>
</p>

<p align="center">
  <a href="https://github.com/OnishellT/traziel/actions/workflows/ci.yml"><img src="https://github.com/OnishellT/traziel/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI" /></a>
</p>

Works with your subscriptions on Claude Code, Codex, Cursor, Grok Build, OpenCode, Antigravity, Pi, omp, fx, Hermes Agent, and Devin. If they’re installed and logged in, Traziel can run them. Tabs are sessions. The composer is the input. Traziel does not sell tokens.

## Install

Install and sign in to at least one supported agent first. See [provider setup](docs/providers.md) for instructions.

Published packages are in [Releases](https://github.com/OnishellT/traziel/releases)
once a preview is tagged. Until then, [build it from source](#build-from-source).
See [installation](docs/install.md) for each platform.

## Get started

Open a project folder, choose an agent, and send a message. Each tab is a session. Split panes to work with sessions side by side.

- Keep conversations organized by project.
- Use separate Git worktrees for parallel tasks.
- Edit files and review changes in the app.
- Start a message with `/operator` to let an agent open sessions and manage worktrees and notes.
- Turn on the [engineering workflow](docs/native/README.md#engineering-workflow) to go from a request to a verified delivery.

Trazos are experimental agents that work across your projects. They keep a memory and can run scheduled tasks you set up with them.

Traziel is still early. Report problems in [Issues](https://github.com/OnishellT/traziel/issues).

## Guides

- [Provider setup](docs/providers.md)
- [Installation](docs/install.md)
- [Agent access with /operator](docs/agent-access.md)
- [Remote sessions, experimental](docs/remote-access.md)

## Build from source

With Node.js 22+ and a current stable Rust toolchain (see
[platform dependencies](docs/building.md)):

```sh
npm run native:dev     # launch with a separate development database
npm run native:build   # create an optimized app
npm run native:check   # formatting, Clippy and tests
```

No `npm install` is needed. Type `r` then Enter in the development terminal to
rebuild and restart. The [native guide](docs/native/README.md) covers data
locations, checks and limits. Read [CONTRIBUTING.md](CONTRIBUTING.md) before
opening a pull request.

## Profiles
Traziel keeps its data, credentials and `traziel://` links separate.
Use **Settings → General → Import profile** to copy an existing profile
without changing the source. Original MIT work © 2026 Nick.

## License

[MIT](LICENSE). Provider names and logos are trademarks of their owners. See [NOTICE](NOTICE).
