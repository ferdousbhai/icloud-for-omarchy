# The same work across several repositories

One agent per repository, each in its own working copy, with you reviewing and pushing. Do
this only when the user asked for it: it starts many agents, and their builds load the
machine for an hour or more.

## Choose the repositories

List the user's repositories and look at each before including it:

- **Skip one with uncommitted work or unpushed commits** (`git status --short`,
  `git log origin/HEAD..`). Another session or the user is in the middle of something.
- **Skip forks** and anything whose checks the user doesn't own.
- **Skip what is already fast.** A quick `scripts/ci-times` and one timed local check per
  repository tells you; a check under a minute rarely repays an agent.

Tell the user which you're taking and which you're leaving, with the reason, then go on.

## Prepare the machine

Seven cold builds at once is tens of GB.

- Give each agent a build folder on a real disk (say `~/.cache/ci-agents/<repo>`), not under
  `/tmp` if that is a RAM disk (`df -h /tmp`). A full disk makes tests fail or hang in ways
  that look like flakiness, and the agents will chase them.
- A test that needs a temp folder other users can enter may need `TMPDIR` set too.
- Expect timings to be noisy while the others run. Only back-to-back measurements compare.

## The brief

Write it once as a file and point every agent at it. It must say:

- The goal: the local check and CI faster, checking no less. Read this skill's SKILL.md and
  `references/causes.md` first (give the absolute paths).
- Work in a git worktree of your own at a given path, on top of the remote's default branch.
  Never in the user's checkout.
- Where build output and temp files go.
- Measure before changing; change one thing at a time; prove it (same work, a planted
  failure, repeated under load).
- **One commit, not pushed.** No release, no deploy, nothing sent anywhere.
- Don't change app code. Report app faults instead.
- Don't touch the user's real config or accounts; use the repository's own fakes.
- The report to send back: the format in SKILL.md, plus the commit's hash and path.
- Clean up everything except the worktree and the timing logs.

Give each agent its repository's path and anything already known about it. Don't tell it what
you expect it to find.

## As each one reports

An agent's report is a claim. Before pushing:

1. Read the diff itself (`git show` in its worktree), not the summary.
2. Check the parts that could lose a check: how exit statuses are collected, what is
   selected, anything removed. Test a doubtful shell construct yourself.
3. Check the remote hasn't moved (`git fetch`, `git log HEAD..origin/<branch>`).
4. Push the way the user's rules say, then watch CI to the end. If CI fails on something that
   was already broken, fix that too or say so; don't leave the repository red.
5. Compare CI with the earlier runs, remembering that the first run after a cache change is
   cold.
6. Remove the worktree (`git worktree remove`) and the build folder, and bring the user's
   checkout up to date if it was clean.

## The summary for the user

One table: repository, local check before and after, CI after the push (and how many runs
that figure rests on). Then the real problems found, grouped by repository; then the one or
two changes that carry risk and how to undo them; then the decisions that are the user's
(app faults, tests that may not earn their place, release-workflow changes not yet tested).
