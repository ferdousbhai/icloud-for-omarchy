# The suspects

Causes of slow checks, most rewarding first within each group. For each: the evidence that
confirms it (don't act without it), the fix, and how the fix goes wrong.

Contents: [Tests](#tests) · [Builds](#builds) · [Caches](#caches) ·
[The workflow](#the-workflow) · [Releases](#releases) · [Not causes](#not-causes)

## Tests

**Scripted UI or end-to-end tests run one after another.**
- Evidence: a loop over scripts, each starting an app, a display or a daemon; the processors
  are mostly idle while it runs.
- Fix: run them side by side under the rules in SKILL.md, each with its own display, port and
  folders handed out by the parent.
- Backfires: a window starved of processor answers late and a script's next key misses. Cap at
  half the processors, and prove it with `scripts/repeat -c 4 -l`.

**Fixed sleeps and waits for readiness.**
- Evidence: `sleep` in test scripts or sources, or in the workflow before using a service.
  Count only the ones every run pays, not ones on a failure path.
- Fix: wait for the condition (the socket answers, the line appears, the file exists), polling
  briefly, with a limit.
- Backfires: a sleep that is itself what's tested (idle exit, debounce, a timeout) must stay.

**One test doing far more work than it needs.**
- Evidence: the test runner's per-test times; one test is most of a suite. Typically something
  rebuilt for every item of a loop.
- Fix: build it once. Keep the assertions exactly.

**A process or a binary started for each item.**
- Evidence: a subprocess per case, or in Rust one linked binary per `tests/*.rs` file
  (`cargo test --no-run` time, and one `Running tests/<name>.rs` line per file).
- Fix: fewer processes; in Rust, one integration target with modules.
- Backfires: tests that were isolated now share a process and run in parallel, so fixed ports
  and shared folders start to collide; and one large test binary relinks whole on any test
  edit. Compare the list of tests before and after.

**Test concurrency set by guess.**
- Evidence: a fixed thread or worker count, or serial tests, with idle processors; or "all
  cores" where memory or one shared service is the real limit.
- Fix: find what forced the setting (a fixed port, one database, one temp path), give each
  worker its own, then measure a few settings.
- Backfires: more workers than the machine carries is slower, and an occasional
  out-of-memory run means the setting is not faster.

**Tests that wait on something outside.**
- Evidence: network calls, a real service, a package download inside a test.
- Fix: a stand-in at the boundary, with an un-stubbed call made to fail loudly.
- Backfires: keep one run against the real thing, or the stand-in drifts from it.

**A test that hangs instead of failing.**
- Evidence: a run that took the job's timeout; a test waiting on something that will never
  come (a full disk, a port taken).
- Fix: make that wait fail with its reason. Set a job timeout from the measured slowest good
  run plus a margin, not a round number.

## Builds

**The same code compiled more than once.**
- Evidence: the same `Compiling <crate>` lines in two steps of one log. Lint, test, a feature
  build and a release build each compile the tree under different settings.
- Fix: align the settings where the difference isn't the point, or build the variants in one
  invocation.
- Backfires: a variant that exists to test a feature or a platform is coverage; keep it.

**Dependencies built unoptimised, with full debug info.**
- Evidence: tests whose time is inside libraries (compression, parsing, crypto); linking is a
  large part of every test build; a build folder of tens of GB.
- Fix (Rust): `[profile.dev.package."*"]` with `opt-level = 2`, and `debug = false` if linking
  dominates. The workspace's own crates build as before.
- Backfires: a from-scratch build gets slower, so CI's first run after the change is slower
  and a cold-cache CI may never gain. Measure warm and cold, and judge CI on a warm run. It
  also reaches any test step in a package build.

**Nobody has read the compiler's own report.**
- Evidence: the compile is the biggest phase and caching is already ruled out.
- Fix: `cargo build --timings` (or the toolchain's equivalent) under the same conditions as
  the slow job; act on the crate or setting it names.
- Backfires: link-time optimisation and codegen settings change what ships. A setting for the
  check must not become the release setting unnoticed.

**Lint or test builds something it never uses.**
- Evidence: a build step inside a check whose output nothing later loads.
- Fix: narrow the build. Check first for anything that loads the output at run time.

**Bundled C libraries compiled from source every time.**
- Evidence: a `-sys` crate's build script is a top entry in the timings.
- Fix: use the system package where the image has it.

## Caches

A cache is a trade: time to restore and save, against work avoided on a hit. It can lose.

**A cache that costs more than it saves.**
- Evidence: restore plus save time against the build time avoided, on runs that hit versus
  runs that missed (the cache step's own log line says which). A multi-GB build folder can
  take a minute to restore and more to save.
- Fix: cache less (the package store, not the expanded tree; dependencies, not the workspace's
  own output), or remove it and say that every run now takes the miss path.

**A cache saved where nothing can restore it.**
- Evidence: the key contains a commit, a run number or a version tag with no stable
  `restore-keys` prefix; or it is saved by a tag-triggered run. GitHub scopes caches by ref: a
  tag's cache can't be restored by another tag, and a branch's only by itself and its children.
- Fix: save from the default branch under a key later runs can match; in release workflows
  restore only.
- Also check the total: GitHub evicts past 10 GB per repository, so a few large per-release
  entries push out the one that mattered.
- In Rust workspaces, keying on the whole `Cargo.lock` spawns a new multi-hundred-MB cache on
  every workspace version bump; hash only third-party packages (entries with `source` in
  `Cargo.lock`) plus the compiler/system-library versions.

**A cache that never hits, or hits and doesn't help.**
- Evidence: "cache miss" on every run; or a hit, and the build step is no faster (absolute
  paths or timestamps differ on a fresh runner, so the tool rebuilds anyway).
- Fix: fix the key or the path (inside a container, `$HOME` and the build folder may not be
  where the cache action looks); or drop it.
- With `sccache` on Arch Linux, a 100% C/C++ hit rate alongside 0% Rust hits usually means
  either `sccache` is hashing all of `/usr/lib/*.so` (Arch's `rustc` sysroot is `/usr`) or a
  random `mktemp -d` is leaking into `--remap-path-prefix` in `RUSTFLAGS`. See `r2-sccache.md`.

**No cache where one would pay.**
- Evidence: every run downloads and builds the same dependencies, and the lockfile rarely
  changes.
- Fix: cache keyed on the lockfile and the toolchain or image version. One job saves; the
  others restore. For Rust/C/C++ release/tag builds, Arch package builds, or cross-repo shared
  crates, see `r2-sccache.md` (pure R2 `sccache` for native packages; hybrid trimmed `target/` +
  R2 `sccache` for everyday check jobs).

## The workflow

**Setup repeated in every run.**
- Evidence: package installation in a fresh container, tool downloads, a system upgrade,
  taking a fixed slice of every job.
- Fix: a prebuilt image, or caching the downloads.
- Backfires: an image has to be rebuilt to stay current; on a rolling distribution a stale
  image is its own source of breakage.

**The same work in two jobs or two workflows.**
- Evidence: two jobs running the same command on the same commit; a workflow that fires on
  both `push` and `pull_request` for one change; a check that runs again for the tag of a
  commit it already passed on.
- Fix: one of them. Check which is the one a branch rule or a release script relies on.
- Backfires: "build once, hand the result to the rest" adds a job everyone waits on and can
  lengthen the wait while shortening the bill.

**Many small jobs each paying to start.**
- Evidence: several jobs whose setup is as long as their work.
- Fix: one job running them side by side. This saves bill, rarely wait, and costs separate
  red marks and separate re-runs.

**Runs that nobody is waiting for any more.**
- Evidence: two runs of one workflow on one branch overlapping in time.
- Fix: a `concurrency` group that cancels the older run, never for release or deploy
  workflows.
- Backfires: on a branch people push straight to, a cancelled run means that commit never got
  a full run. If a release is cut from an arbitrary commit, it needs its own.

**Everything runs for a change that touches one corner.** See `changed-only.md`.

**Work done under emulation.**
- Evidence: a build for another architecture under QEMU or in a foreign-architecture
  container.
- Fix: a native runner for that architecture. Cross-compiling an app with system GUI
  libraries is rarely worth the trouble.

## Releases

Release workflows run rarely, so they rot unseen and any change waits months for its first
real test.

- **Building twice what one job already built**, or re-running the full check on a commit
  that passed it.
- **Upgrading a whole system image** when the build needs a few packages (kernel and firmware
  upgraded inside a build chroot).
- **Saving a cache** per release that nothing will restore.
- **Verification that waits** on a registry or a mirror with a fixed sleep.

Say of every change here that it is untested until the next release, and how to undo it.

## Not causes

- **Waiting for a runner.** Real, but not in the repository. Report it.
- **A platform outage.** If many unrelated runs fail or stall at once, check the provider's
  status page before reading logs.
- **A full disk.** A build folder on a RAM disk or a small runner fills, and tests fail or
  hang with errors that look like flakiness. Check free space before believing a new failure.
- **Tidiness.** Old action versions, unused variables, an artifact nobody downloads: fix them
  if you're there, but they are not why the check is slow.
