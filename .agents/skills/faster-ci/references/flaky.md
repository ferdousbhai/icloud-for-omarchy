# A test that fails now and then

Speeding checks up finds flaky tests: side by side and under load, anything that was racing
on time starts to lose. That is a finding, not a setback. The speed-up usually didn't cause
it; it removed the slack that hid it.

## 1. Is it flaky, and how often?

- Run the *unchanged* version under the same load: `scripts/repeat -n 20 -c 4 -l -- <test>`.
  If it fails there too, the test was already flaky, and the count is its rate.
- For a failure seen in CI, read the history rather than one run
  (`gh run list --workflow <file> --status completed --limit 60 --json conclusion,headSha`).
  Passes and failures interleaved on unchanged code mean flaky. An unbroken run of failures
  from some commit on is a real regression: find that commit instead.
- Confirm it is the same test failing each time. A red run can be red for another reason.
- Rule out the machine before the test: a full disk, a port held by another run, a provider
  outage. These look like flakiness and aren't.

Write the rate down (failed / runs). The proof at the end is sized by it.

## 2. Reproduce before changing anything

A fix for a failure you never saw is a guess. Climb until it appears, and stop there; that
rung is where the fix is proven.

1. The test alone, once.
2. The test alone, repeated (`scripts/repeat -n 20`; `-x` stops at the first failure).
3. With its neighbours, in the order and on the worker count the check uses.
4. On fewer processors (`-c 4`, then `-c 2`).
5. With the machine kept busy (`-l`).

If nothing reproduces it, ask what the failing machine has that this one lacks (a coarser
clock, another filesystem, another timezone, slower disk) and force that condition. If it
still won't appear, the fix rests on reasoning alone: say so in the report.

## 3. Find the cause

| What you see | Usual cause |
|---|---|
| A wait for a window, element or line times out | The test acted before the app was ready: no wait for the thing the next step needs |
| Passes alone, fails beside others | Shared state: a port, a display, a folder, a global setting, an order of tests |
| Fails only on few processors or under load | A real race, or a deadline that was only ever met by luck |
| Fails near midnight, or on a slow machine | The real clock, where a fixed one was meant |
| An assertion on order or on generated names | Something unordered treated as ordered |
| Just-written data isn't seen | A missing flush, or eventual consistency |

Read what the log says just before the failure. The cause is often printed there as a
warning, ahead of the symptom.

## 4. Choose the outcome

- **Fix the test**, when it guards something real: wait for the specific condition, give it
  its own port or folder, freeze the clock, sort before comparing.
- **Report the app**, when the race is in the product. A person who presses the key as fast
  as the test did gets the same result. Don't change app code inside a speed-up; describe the
  fault, where it is, and how to reproduce it, and keep the test from tripping on it only in
  a way that doesn't hide it.
- **Move it down a level**, when the flakiness comes from how much it starts up to prove
  something a smaller test could prove.
- **Delete it**, only with the user's say-so, and only after naming what still covers the
  behaviour (file and line) or saying plainly what is lost.

Never: a sleep before the assertion, a longer timeout, a retry around it, a skip, a looser
assertion. Each makes the check green and leaves the fault in place.

## 5. Prove the fix

Repeat it under the conditions that reproduced the failure. If it failed about 1 run in k,
run at least 3k times and at least 20; all must pass. (3k clean runs leave about a 5% chance
the fault is still there at its old rate.) Any failure means the cause was wrong or
incomplete: go back to step 3.

Then run the surrounding suite once, to see nothing nearby broke.

## 6. Report it

```
Test:        <file and name>
Rate before: <failed/runs, under which conditions>
Cause:       <one or two sentences>
Outcome:     fixed the test | app fault reported | moved | deleted (with approval)
Proof:       <N of N passes, under which conditions> | by reasoning only
Left open:   <the app fault, sibling tests with the same pattern, or nothing>
```
