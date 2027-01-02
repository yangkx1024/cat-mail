# Run tests with nextest and fill test gaps

- Date: 2027-01-02
- Type: refactor

## Background

A review of the test suite: what is missing, what is repeated, and why the CI test step is
slow. With a warm cache the step took 162 s on Linux, 181 s on macOS and 374 s on Windows.
About 60 s (164 s on Windows) of that builds the tests; the rest runs them, and 67–81 s of
the run is one binary, catmail-gui. Its window tests share one engine per process, so under
`cargo test` they wait for each other behind a lock (`Turn`), and each idles about 0.3 s
while the window settles. Run one after another on a developer machine, all 1680 tests
take 120 s, 64 s of it in catmail-gui.

The review also listed what no test covered; the larger gaps are filled here.

## Decisions

- Tests run with `cargo nextest run`, in CI and in the docs. Each test is a process of its
  own, so the window tests no longer wait for each other: the whole suite runs in about
  8 s on a 16-core machine. `cargo test --workspace` still works and runs the same tests.
  nextest runs no doc tests. There was none, and running them as a step of their own
  (`cargo test --doc`) built the dependencies a second time: 79 s on Linux, 189 s on
  Windows, for nothing. The library crates now say `doctest = false`, so an example in a
  doc comment is plainly not compiled, under `cargo test` either.
- nextest stops a test after two minutes (`.config/nextest.toml`), so a wait that never
  ends fails the test instead of holding the job.
- catmail-core's integration tests are one binary (`tests/main.rs`, a module per file)
  instead of fourteen. Each binary linked the whole engine; the files stay where they
  were. Helpers that three files had each added to `Env` under the same name were renamed.
- No test was deleted. The review found few true duplicates; the pairs that look alike
  differ in the fault or the path they take.
- Waits of a fixed length that prove nothing happened stay as they are in catmail-core
  (`prefetch.rs`, `watch.rs`): under nextest they overlap and cost no time, and shorter
  ones would prove less. In the window tests they were measured against how fast the
  thing they rule out shows (under 10 ms) and cut to 100–150 ms.
- Not done: the store's tests take 25 s on Windows against 3 s on Linux. What is slow
  there wasn't measured; nextest's per-test times in the first Windows run will show it.

## Implementation

- `.github/workflows/ci.yml`, `.config/nextest.toml`, `flake.nix` (nextest in the dev
  shell); README, AGENTS.md and `docs/architecture/testing.md` name nextest.
- The 0.3 s every window test idled: the sideways scrollbar of a web view
  (`catmail-gui/src/web/sideways.rs`) faded out as it was built, from hidden to hidden,
  and ran 300 ms of frames for it. It now fades only a bar that was shown, in the app too.
  The window tests took 64 s one after another, and take 39 s with 18 more of them.
- Slow tests: the flags window is a tuning value (`EngineTuning::flags_window`), so its
  test stores 10 messages instead of 10,000 (3.8 s → a few ms); the IDLE slow-down test
  waits 1 s instead of 3 s; the toast that expires after 4 s is tested on a clock the test
  moves (`Desktop::start_on_held_clock`).
- Five polling loops without a time limit in catmail-core's tests now use
  `FakeImap::wait_until`, which fails after 10 s.
- A fix found on the way: a malformed SMTP reply line, up to 64 KiB, went whole into the
  error shown in the outbox and the logs. Its first 200 bytes are quoted now
  (`catmail-proto/src/smtp/session.rs`).
- New tests:
  - store: a database of each earlier schema version, holding rows, opens with them
    (`schema/mod.rs`); a streamed `put` of content already stored restarts its grace
    period; every composite `(id, account_id)` key refuses another account's row;
    contradictory flag and label changes, and another account's label or rule folder.
  - html: script URLs however they are written, and elements that load or run something.
  - proto: SMTP replies that are malformed, cut off or without end.
  - core: a failed account removal keeps the password; sending in the background never
    resends a message whose confirmation was lost, after a restart either; a sync cut off
    right after a UIDVALIDITY change keeps nothing of the old folder; emptying Gmail's
    Trash deletes there only.
  - mcp: `list_pending` with a refused change, `label` removing, `label` on a standard
    account, `search` asking the servers only when told to.
  - cli: `read`, `attachment`, `gc`, `ops`, `label`, `ls`, `search` and `serve` are run
    and what they print is checked (`test_support::Printed` keeps a command's output for
    the test).
  - gui (`src/tests/`): the Outbox view, reply all and forward, attachments, sending to
    nobody, removing an account, the agents page, Gmail labels, marking and the list
    filters.
- Verified with `cargo nextest run --workspace` and `cargo test --workspace` on Linux.
  macOS, Windows and the real servers are for CI to show.
