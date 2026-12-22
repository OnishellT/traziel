# Engineering workflow fixture

`npm run native:dev -- --fixture` (isolated data only) copies `project/` into
`$TRAZIEL_DATA_DIR/workflow-fixture/alpha` and `.../beta`, configures
the workflow for both (beta overrides retries and limits; alpha inherits
everything), adds a request with two local tickets per project, sample chats,
and the formal rules in `formal.json` as `.traziel/workflow/formal.json`.
Running it again with the same data directory changes nothing.

Controlled test battery (all real commands, no simulated output):

| Check | Command | Runner output |
|---|---|---|
| `node-unit` | `node --test --test-reporter=tap tests/discount.test.mjs` | TAP, one tile per test |
| `rust-unit` | `rustc --test` of `tests/unit.rs`, then run it | libtest, one tile per test, one ignored |
| `links` | `sh scripts/links.sh` | totals only, one labelled group |

**Failure switch.** Create `switches/fail` in a fixture project
(`touch switches/fail`) and `node-unit` fails in the test
`switchable: fails while switches/fail exists`; delete it and repeat that test
to see it pass. The fixture never creates or removes the switch.

**Slow switch.** Create `switches/slow` and the test `slow: waits while
switches/slow exists` waits about a minute, so a run can be cancelled while
it is going (its tile stays waiting and ends as cancelled).

**Checks.** `TRAZIEL_FIXTURE_CHECKS=1` (with `--fixture`) adds to alpha the chat
"Workflow · alpha · ready to check": an approved contract and one ticket,
`floor`, implemented by a fixture chat and handed in for checking. Its checks
are the project's three test commands, so opening that ticket on the board
shows the live test grid, the results reach the engine and the delivery report
lists every attempt. Alpha's ticket T1 declares the same checks but was never
handed in: its results are kept in the run's registry only, and the grid says so.

Formal rules: `i1-examples` checks the discount statement on accepted and
rejected examples with Node (examples, not a proof); `i1-proof` asks Verus for
a proof and is reported as "tool not available" when `verus` is not on PATH.

**Task board and Jira.** `jira.json` is a canned Jira (project `PRJ`, plus an
issue of another project the board must not show) served by
`traziel_core::workflow::board::Simulated`; `--fixture` installs it as the
board's only Jira source, so nothing reaches a real Jira. Both projects link
Jira key `PRJ` and get local tasks (one long title, one blocked, one linked to
a Jira issue and to a sample chat). Beta also gets a cached Jira read from two
hours ago, so its board shows the stale and offline states when the board's
"Go offline" switch is used. The board header has that switch only while the
simulated source is in use.

**Delegation.** `TRAZIEL_FIXTURE_DELEGATION=<harness>` (with `--fixture`) adds
to beta the chat "Workflow · beta · ready to delegate": an approved contract
and a plan of two tickets (`floor`, then `docs`, which waits for it) whose first
ticket has not been handed to a chat yet. Opening that chat hands it over, and
the app shows the hand-over (animation, link, who works, what blocks it). The
chat that receives the ticket is a real one for that harness: use an id that is
not installed (for example `fx`) to see everything without any model being
called. `TRAZIEL_REDUCE_MOTION=1` starts the app with reduced motion.
