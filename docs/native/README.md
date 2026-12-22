# Traziel preview

Traziel is an experimental Rust + GPUI app with its own Cargo workspace and
lockfile in `crates/traziel-gpui/`.

## Requirements

- Node.js 22+ and a current stable Rust toolchain.
- On macOS, Xcode with macOS components.
- Linux core checks need D-Bus headers and pkg-config (`libdbus-1-dev` and
  `pkg-config` on Debian/Ubuntu).
- At least one installed, signed-in agent CLI. See [provider setup](../providers.md).

The native commands do not require `npm install` or a frontend build.
macOS is the primary preview target. A Linux ARM64 source build has been
smoke-tested in a VM; Linux x64 packages and Windows GUI interaction still need
runtime testing. See [preview limitations](parity.md).

Fenced `mermaid` blocks render as native diagrams in Markdown previews and
conversations. See [Mermaid diagrams](mermaid.md) for examples and limitations.
For interactive visuals, use `/visualize` in an idle local desktop conversation
or ask a Trazo directly. See [session visuals](visuals.md) and the
[release notes](release-notes.md).

## Trazos

A Trazo's **Overview** tab brings together its current activity, a contribution
calendar, today's work, upcoming habits and new documents. **Sub-agents** lists
the sessions it launched, with their model, provider, checkout and state. Trazos
are prompted to delegate longer tasks to background sessions, whose final
reports return to the Trazo chat.

Contribution counts come from the Trazo's sessions, including saved history:
commits and pull requests opened, merged or reviewed through supported agent
tools. Opened pull requests are checked for later merges through the GitHub CLI.
Records are stored in `traziel.db.gpui.sqlite3` alongside native preferences
when using the installed desktop database.

In the Trazo's **Settings → General → Heartbeat** section, **Check in on its own**
controls inactivity checks. They are enabled by default with a 30-minute quiet
interval; choose 15 minutes, 30 minutes, 1 hour or 2 hours, or turn them off.
While the native app is running, an idle Trazo with an existing conversation can
review sessions, notes and inbox changes in its assigned projects and suggest
up to two follow-ups. It can also perform recurring checks already described
in its soul's standing instructions. New work is proposed for the user to accept.

Heartbeats keep the Trazo's selected permission mode and use its provider account,
with a smaller model when its catalog offers one. Quiet checks leave no report
or retained side session, and repeated quiet results extend the interval up to
four hours. Recent suggestions and the last check time are saved in the Trazo's
`heartbeat.json` file to avoid repeating
the same follow-ups after a restart. Scheduled habits take priority over
heartbeats. Live scheduler and provider behavior still need broader testing.

## Develop

From the repository root:

```sh
npm run native:dev
```

Development uses a separate database. To open a particular project:

```sh
npm run native:dev -- --cwd /path/to/project
```

Type `r` then Enter in the terminal to rebuild and restart. The current app stays
open until the new build succeeds. Ctrl+C stops the app and runner. There is no
hot reload or automatic rebuild on save.

On macOS, the command packages and launches `Traziel.app`. Other
platforms launch the executable directly.

## Build

```sh
npm run native:build
```

This creates an optimized build without launching it. **The release app uses the
installed Traziel database, and changes save there.** No extra flags are needed.

On macOS, open:

```sh
open "crates/traziel-gpui/target/release/Traziel.app"
```

The application ID is `traziel.native`. Local source builds are signed locally, without
Apple notarization or configured automatic updates. Linux and Windows builds
produce a standalone executable
under `crates/traziel-gpui/target/release/`. `CARGO_TARGET_DIR` and
`CARGO_BUILD_TARGET` can change these output paths.

The **CI** workflow in GitHub Actions runs the checks and builds the app; see
[continuous integration](../building.md#continuous-integration).

## Data and configuration

Development stores `traziel.db` under:

| Platform | Development directory |
| --- | --- |
| macOS | `~/Library/Application Support/Traziel Development/` |
| Linux | `$XDG_DATA_HOME/Traziel Development/`, or `~/.local/share/Traziel Development/` |
| Windows | `%LOCALAPPDATA%\Traziel Development\` |

`TRAZIEL_DATA_DIR` overrides this development directory.

Release builds open `traziel/traziel.db` under macOS Application Support,
Linux's XDG data directory, or Windows' `%APPDATA%`. Use **Settings → General → Import profile** or
`traziel --import-profile PATH` to copy a compatible database without modifying it. The app uses the same desktop schema
and session IDs, so what is imported keeps them. GPUI preferences are saved beside the
database in `traziel.db.gpui.sqlite3`.

**Import profile** also copies the supported desktop preferences and workspace
state from the imported app's webview localStorage on macOS and Linux. Nothing
is read from it at launch. The Windows WebView2 reader is
implemented and covered by synthetic fixtures on Linux; reading a real Windows
profile remains unverified. Native preference edits are stored separately.
Some desktop layout concepts still need native support; see
[preview limitations](parity.md).

The Windows reader always opens a temporary copy of localStorage. Copying while
the other app is writing is best-effort: an inconsistent copy can leave desktop
preferences incomplete. Close that app before importing its profile.

To inspect the installed database without opening a window or changing it, use
the executable from a release build:

```sh
crates/traziel-gpui/target/release/traziel --check-data
```

On Windows, the terminal prefers PowerShell 7 (`pwsh.exe`), then Windows
PowerShell (`powershell.exe`), with `COMSPEC`/`cmd.exe` as the fallback. A `SHELL`
environment variable pointing to an installed native executable overrides this
order. Missing executables and Unix-only shell paths are ignored.

Provider CLI paths can be changed in Settings → Providers. CLI authentication
continues to use each provider's existing sign-in.

## Checks and fixtures

```sh
npm run native:check
```

This runs the script tests, Rust formatting, strict Clippy and native tests.
Core tests run in parallel; the app's run one at a time, to isolate rendering
state.

On macOS with a Metal device, the renderer regression opens no window:

```sh
cargo test --manifest-path crates/traziel-gpui/Cargo.toml --locked -p traziel-gpui --profile native-dev overlapping_shell_pane -- --ignored
```

The provider smoke example uses an existing CLI login. `--models` only discovers
the catalog; without it, it makes two real provider requests:

```sh
cargo run --manifest-path crates/traziel-gpui/Cargo.toml --locked -p traziel-core --profile native-dev --example provider_smoke -- cursor --models
```

A synthetic long-history fixture uses development data and makes no provider
request:

```sh
TRAZIEL_DATA_DIR=/tmp/traziel-lab npm run native:dev -- --fixture
```

Fixtures are refused with production data. Use a fresh temporary directory when
you want an empty fixture store.

## Engineering workflow

An optional request-to-delivery flow inside the chat: you write a request, an
independent reviewer and you approve one contract, tickets run in their own
chats, project tests feed a live grid, and a review view closes the run. Closing
never publishes anything. With the flow off (the default) the chat is unchanged
and no `workflow_*` table is created.

- Where it lives: `crates/traziel-core/src/workflow/` (state machine, checks,
  contract, delivery; no UI) and `crates/traziel-gpui/src/workflow/` plus
  `shell/workflow.rs` and `conversation/workflow_strip.rs`. Design and per-task
  status: [engineering-workflow](engineering-workflow.md).
- Enable it: Settings → General → Engineering workflow (global), or the same
  section in a project's settings. A project inherits the global values until it
  changes one; "Inherit again" clears the override, and "Inherit" is not "Off".
  Test commands, paths and the Jira project key are per project. The board only
  reads Jira, through the existing Jira connection.
- Jira from a chat: once Jira is connected in Settings, local agents can read and
  change it with `traziel app jira.*` (`app help` lists the actions; there
  is no delete). The app makes the requests, so the token never reaches the agent.
  Read-only and plan chats can only read; remote projects are refused. A sandboxed
  Codex chat may need your approval to run the command.
- Development fixtures (only with `--fixture`, which is refused with production
  data) seed two projects, `alpha` and `beta`, under `<data dir>/workflow-fixture`
  with a canned Jira. Optional switches read at seeding time:
  `TRAZIEL_FIXTURE_CHECKS`, `_REVIEW` (`1` or `formal`), `_VERIFY`, `_STALE`
  (an approval of an older version), `_DELEGATION=<harness>`,
  `_ESCALATED=<harness>`, and `TRAZIEL_FIXTURE_JIRA_OFFLINE` to show the offline
  state. `TRAZIEL_REDUCE_MOTION=1` asks for reduced motion on Linux.

## Contributing

See [architecture](migration.md) for the crate boundaries and renderer patches,
and [preview limitations](parity.md) for remaining work. The
[session visuals guide](visuals.md) documents the agent-facing visual API and
examples.
