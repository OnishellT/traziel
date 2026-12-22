# Contributing

Traziel is early and has one maintainer, so small and focused changes land much
faster than large ones. Bug reports and fixes are welcome.

Before starting something that moves product direction (a new surface, a new
provider, a refactor that changes the shape of the app), open an issue first.

## Get it running

You need Node.js 22+, a current stable Rust toolchain and at least one provider
CLI installed and signed in. See [provider setup](docs/providers.md) and the
[platform dependencies](docs/building.md).

```sh
npm run native:dev
```

It uses its own development database, not the one of an installed Traziel.

## Where things live

- `crates/traziel-core/` - providers, storage, Git, integrations and the
  engineering workflow. No UI.
- `crates/traziel-gpui/` - the app: shell, composer, transcript, editor, settings.
- `crates/mobile-link/` - the encrypted link with a paired phone.
- `vendor/` - the pinned GPUI crates and their patches.
- `scripts/` - development, packaging and asset generators.
- `src/`, `src-tauri/` - the few files of the original client that tests compare
  with and generators read. They are not an app.
- `prototypes/` - standalone prototypes with their own dependencies.

See [architecture](docs/native/migration.md) for the boundaries between crates.

## Before you push

```sh
npm run native:check
```

It runs the script tests, `cargo fmt`, strict Clippy and the Rust tests, as CI
does. CI also builds the app on Linux, macOS and Windows.

## Pull requests

Keep a PR to one thing, and say what changed and why. If it changes the UI, add a
before/after screenshot. The **CI** check must be green.

Be kind: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Security reports:
[SECURITY.md](SECURITY.md).
