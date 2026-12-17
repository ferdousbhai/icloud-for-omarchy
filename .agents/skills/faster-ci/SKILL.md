---
name: faster-ci
description: Make CI faster without checking less - a repository's GitHub Actions workflows and the local check script they run (bin/check, make test, a pre-push hook). Use whenever the user says CI or the tests or the checks are slow, asks why a push or a release takes so long, wants CI sped up, audited or made cheaper, complains that every push runs tests that have nothing to do with the change, or wants the same done across several of their repositories. Also use before running tests or checks side by side to save time, before adding, changing or removing a CI cache, and when a speed-up has made a test start failing now and then. Measures where the time goes first, changes one thing at a time, and proves both that the result is faster and that it still catches what it caught.
---

# Faster CI

The work is finding where the time really goes and removing it, with proof. It is rarely a
matter of knowing a trick: in seven repositories this method was first used on, the cause was
different in most of them, and the obvious suspect (the CI workflow file) was almost never it.

Three rules hold throughout.

- **Speed is never bought by checking less.** Every test, lint and build that ran before still
  runs somewhere it can stop a bad change. Moving a check is allowed; losing one is not.
- **Measure, then change, then measure the same way.** A step's time is the most a fix to it
  could save, never the saving. The saving is what the second measurement shows.
- **Say which clock.** *The wait* is what a person sits through: the local check, or push to
  done in CI. *The bill* is runner time added up over jobs. They move apart: one more parallel
  job shortens the wait and raises the bill; merging jobs does the reverse. Lead with the wait
  unless the user asked about cost.

## 1. Measure

**The local check.** Find what the repository calls its check (`bin/check`, `make check`,
`.githooks/pre-push`, CONTRIBUTING). Time each phase of it, not just the whole: wrap the
phases with `date +%s.%N`, or run them one by one. Take two readings and keep them apart:

- *Warm*: everything built, then the sources touched (`find src -name '*.rs' -exec touch {} +`
  or the like). This is a developer's second run, and CI's run on a cache hit.
- *Cold*: nothing built. This is CI's run on a cache miss.

**CI.** Run `scripts/ci-times` in the repository (`--workflow ci.yml --runs 12`, `--all` to
include failed runs). For each job it prints the wait for a runner, the run time, and each
step's median and slowest time over recent runs.

Read it with these in mind:

- **A wait for a runner is not work.** A "15 minute" job that queued for 14 is a 1 minute job.
  Report queueing separately; nothing in the repository fixes it.
- **Find which job finishes last**, and the next one down. Shortening a job below the
  second-slowest saves no wait at all, only bill.
- **When a step just calls a script, the script is the unit.** A workflow whose one long step
  is `bin/check` tells you nothing; get the phases from that step's log
  (`gh run view <id> --log`, with timestamps) or from the local timing.
- **One run is not a measurement.** Use the median of several, and give the range. If the
  workflow file changed inside the sample, don't blend the runs before and after.
- **Compare CI with local.** The same script taking six times longer in CI is itself the
  finding: usually a cold build, or fewer processors (GitHub's Linux runners have 4).

Before going further, look at what was already tried: `git log` on the check script and the
workflow files, and any notes in CONTRIBUTING. A change that was made and reverted is cheaper
to read about than to rediscover.

## 2. Find the cause of the biggest part

Take the largest phase and find out *why* it takes that long. "This step is slow" is an
observation; a cause is something a log line, a profile or a count shows: these forty scripts
run one after another and each waits on a window; this crate is compiled twice under
different features; this cache is saved every run and never restored.

`references/causes.md` lists the causes worth checking, each with the evidence that confirms
it, the fix, and how the fix goes wrong. Read it now. Use it as a list of suspects for the
phase you measured, not as a checklist to apply to the repository: most hygiene items in a
workflow file move the wait by nothing.

Before removing or moving anything, write down what it proves that nothing else does. If you
can't name it, find out; don't guess. Something that looks redundant is often there on
purpose.

## 3. Change one thing, and measure again

One change, then the same measurement under the same conditions, back to back. Machines drift
(other builds, thermal limits), so a before-figure from an hour ago is not comparable with an
after-figure now. Keep what earned its place and revert what didn't; several fixes aimed at
the same seconds are alternatives, not a sum.

### Running things side by side

This is the commonest large win and the commonest way to make a check flaky. Two things may
run at once only if all of these hold:

- Neither reads what the other writes.
- They don't write the same place: one build folder (two cargo commands in one workspace wait
  on each other's lock), one cache, one coverage file, one config or state folder.
- Each has its own of anything numbered or named: port, display, socket, temp folder, account.
  Hand these out from the parent, counted, never picked at random by each child: two random
  picks collide sooner or later, and then one app's key presses reach the other's window.
- Neither relies on the other having passed.
- The machine has the processors and memory. As many at once as half the processors is a good
  start for anything that drives a window; a window kept waiting answers late and the next
  key press finds it not ready.

Then keep the check honest:

- Each one's output is kept whole and printed in a fixed order, so a failure reads as before.
- Every exit status is collected. A parallel runner that loses one failure is worse than a
  slow serial one.
- Tests that assert on timing stay serial.
- Concurrency has a peak, and it is found by measuring: try the current setting and two or
  three others on the kind of machine that matters, keep the fastest, stop at the first one
  that is slower or fails.

## 4. Prove it

A faster check that catches less, or fails one run in ten, is a loss. Three proofs, all cheap:

- **Same work.** The tests that ran before still run: compare the list or the count of tests,
  scripts and lint targets before and after.
- **It still bites.** Break one thing on purpose (a failing assertion in one test, a wrong
  expectation in one script) and see the whole check fail and say where. Do this whenever you
  changed how results are collected, what is selected, or what runs where. Put the breakage in
  more than one position if things now run in groups. Then undo it.
- **It holds under load.** `scripts/repeat -n 20 -c 4 -l -- <the changed part>` runs it twenty
  times on four processors with the machine kept busy, and counts failures. Zero is the only
  pass. Do the same to the unchanged version if a failure appears: often the test was already
  flaky and the speed-up only exposed it.

If load exposes a failure, don't paper over it; `references/flaky.md` is how to deal with it.

For CI, the proof is a run on GitHub, and only the user's own rules decide when you may push.
After the push:

- Watch the run to the end (`gh run watch <id> --exit-status`) and compare its steps with the
  ones you measured, with `scripts/ci-times`.
- **The first run after a cache's key or contents change is cold** and proves nothing about
  speed; it can well be slower. Judge on the next run, and say so plainly if you report before
  it exists.
- A change to a release workflow or a release script is not tested until a release runs.
  Say that, and say how to undo it.

## 5. Running only what a change affects

When the complaint is that every push runs everything: this is worth doing, coarsely, and it
is the easiest place to lose a check without noticing. Read `references/changed-only.md`
before proposing it. The short version: skip whole groups by path, write the rules down, run
everything when unsure, and keep a full run on every commit a release is cut from.

## What not to do

- Don't delete, skip or quarantine a test to save time. A test that seems to catch nothing is
  a question for the user, with what still covers it named.
- Don't add retries, longer timeouts or sleeps so a newly failing test passes.
- Don't change the app's code to make a test faster or steadier. If the test found a real
  fault in the app, report it; that is the user's call.
- Don't change what ships to speed up the build: the release profile, optimisation, stripping
  and signing are product decisions.
- Don't cancel or skip release and deploy runs, and don't rename a check that branch
  protection requires.
- Don't claim a saving you didn't measure. "Should save about" is a prediction; label it.

## The report

Lead with the wait, before and after, measured the same way. Then, in this order:

```
<repo>: local check 66 s -> 20 s (warm, back to back, 3 runs each); CI 146 s -> 121 s (one run after the push)

Where the time went        a small table: phase, before, after
What changed               one line per change, with why it is safe
Found along the way        real problems the work exposed: flaky tests, app bugs, broken CI, dead caches
The riskiest change        the one most likely to be wrong, what it was tested with, and how to undo it
Not verified               what no run has proven yet (a warm CI run, a release, a real device)
Looked at and left alone   what was considered and why not, so nobody tries it again
```

Give the number of runs behind every figure. Keep "measured" and "expected" apart. A figure
from one run is "one run", not a result.

## Several repositories at once

Only when the user asks for it: it starts many agents and loads the machine.
`references/many-repos.md` has the brief, the order of work and the traps (a full RAM disk
produced false test failures the first time).

## Files here

- `scripts/ci-times` - where a workflow's time goes, from recent runs. Needs `gh`. Reads only.
- `scripts/repeat` - run a command N times, on fewer processors and under load; count failures.
- `references/causes.md` - the suspects: evidence, fix, and how each fix backfires.
- `references/changed-only.md` - running only what a change affects, and the safety net it needs.
- `references/flaky.md` - a test that fails now and then: reproduce, find the cause, prove the fix.
- `references/many-repos.md` - the same work across several repositories with one agent each.
- `references/r2-sccache.md` - Cloudflare R2 + `sccache` via `ferdousbhai/setup-r2-sccache`, pure R2 vs hybrid caching, and Arch sysroot traps.
