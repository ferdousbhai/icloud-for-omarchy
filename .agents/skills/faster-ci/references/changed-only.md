# Running only what a change affects

The complaint is fair: a one-line change to the docs shouldn't run a thousand tests. The
danger is equally real: a selector that is wrong skips a check silently, and a skipped check
looks exactly like a passed one.

## First, how much is there to save?

Skipping tests still pays for setup, the build and the lint. Take the measured phases: if
tests are a third of the run, a perfect selector saves a third, on the pushes it applies to.
Say that figure before building anything.

## Three levels

1. **Whole groups by path.** A change only to docs runs nothing heavy; only to the web
   worker, its own check; only to packaging scripts, theirs. Cheap, easy to reason about, and
   where most of the waste is. Start and usually stop here.
2. **By package, where the build tool knows the graph.** Run the tests of what changed and of
   everything that depends on it. Use the tool's own graph (`cargo metadata`, a monorepo
   tool's "affected" command); never a hand-kept copy of it.
3. **By individual test, from coverage maps.** Don't. The maps go stale, and when they are
   wrong nothing says so.

## The links the layout doesn't show

A path rule assumes folders are independent. They rarely all are. Before writing rules, find
and write down every case where a change in one place can break another without the build
graph knowing:

- files compiled or copied into another component (assets embedded in a binary, a page built
  into a server);
- one program reading another's output (an app parsing a command's JSON, a widget following a
  daemon's line);
- generated files, shared fixtures, shared test helpers;
- packaging recipes that must change together.

Each becomes a rule: "a change here also runs that".

## The safety net

All of these, or don't do it.

- **Unknown means everything.** A path no rule covers, a selector that errors, or an empty
  selection for a non-empty change runs the full check. Never let "couldn't tell what
  changed" become "ran nothing, passed".
- **Some files always mean everything:** lockfiles, root manifests, the check script itself,
  the selector, workflow files, toolchain and image versions, vendored code.
- **Diff against the right base, which must exist.** In a shallow clone the base commit may
  be missing, and a changed-files tool then reports nothing and exits clean. Fetch the base,
  and treat a missing one as "everything".
- **A full run still happens**, on every commit a release is cut from, and on the default
  branch on a schedule (nightly is enough for a small project). A red full run must reach the
  owner, and a release must not ship a commit the full run hasn't passed. If a release script
  insists on a green run, make sure the run it accepts is a full one.
- **Skipped must not read as passed.** If a branch rule requires a check, a workflow filtered
  out by `paths` leaves it pending forever, and a skipped job reads green. Use one job that
  always runs and gives the verdict.
- **The rules live in one place**, in the check script, so the pre-push hook and CI apply the
  same ones. The hook is where the wait is felt most.

## Prove the selector

- For each rule, a change it should catch: confirm the right checks run.
- A change through each hidden link: confirm the dependent check runs.
- A planted defect in something the selector calls unaffected, reached through a hidden link:
  the scoped check must fail or fall back to everything.
- If history has commits that failed the check, replay the selector on them: each must still
  have run the check that failed.

A large project would run scoped and full side by side for weeks and compare. A small one
doesn't have the traffic; the planted defects are the usable proof, and the scheduled full
run is what catches the rule nobody thought of.

## Sizing the result

Report the share of recent pushes each rule would have applied to, and the time saved on
those. Don't size from the best case (a docs-only push) as if every push were one.
