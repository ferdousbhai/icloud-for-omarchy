# Shared support copies

These products vendor a small set of identical support files. Their installed
apps and CLIs stay independent: there is no new runtime package. Product
services, provider logic, commands and embedded skill text are outside this
shared boundary.

Application UI is shared another way: the look, the Omarchy theme, the icons
and the common widgets are [omui](https://github.com/ferdousbhai/omui), a crate
an app builds in from a git `rev` in its `Cargo.toml` (here, the Photos, Find My
and Reminders windows). Nothing of omui is copied here, so the checker below has no part in
it. The byte copies that remain are the files in the table below.

| Canonical implementation | Copies |
| --- | --- |
| `icloud-for-omarchy/sessiond/src/agent_skill.rs` | `cloud-mail/crates/cloudmail/src/`, `cloud-calendar/crates/cloud-calendar/src/`, `omacloud/crates/omacloud/src/`, `cloud-contacts/crates/cloud-contacts/src/` |
| `icloud-for-omarchy/photos/src/recall_client.rs` | `cloud-mail/crates/cloudmail-gtk/src/`, `cloud-calendar/crates/cloud-calendar-gtk/src/` |
| `icloud-for-omarchy/bin/check-changed` | `cloud-mail/bin/`, `cloud-calendar/bin/`, `cloud-contacts/bin/` |
| `icloud-for-omarchy/bin/test-check-changed` | `cloud-mail/bin/`, `cloud-calendar/bin/`, `cloud-contacts/bin/` |
| `icloud-for-omarchy/.githooks/pre-push` | `cloud-calendar/.githooks/`, `cloud-contacts/.githooks/` |

The last three are what `bin/check --changed` stands on: the selector, its test
and the push hook that asks for it. Each repository's rules stay its own
(`bin/check-changed.rules` and `.cases`). Cloud Mail's hook also releases a
pushed version tag, and Omacloud has a selector and a hook of its own design, so
those are not copies. lastbook-for-omarchy has the selector and its test as
they are here but keeps no record, so nothing checks its copies: copy them there
by hand when they change.

`bin/check-shared-support` is itself identical in all five repositories; its
canonical copy is in icloud-for-omarchy. `bin/check` runs it before product checks.
It reads files only, compares available sibling copies byte for byte, and checks
canonical SHA-256 digests in each product’s scoped `shared-support.json`.
Thus a standalone checkout still detects unrecorded local edits. Normal checks
cover only the current product's shared groups. Missing sibling checkouts are
reported without failing; a missing shared file within an available checkout
is an error.

The local manifest identifies its product, so this checkout can have any
name (including a release archive or worktree name). Available peer checkouts
are discovered under the repository names above in the same parent directory.
Use `python3 bin/check-shared-support --workspace-root /path/to/siblings` to
select a peer directory explicitly; the invoking product still resolves to
its actual checkout path. Use `--require-all` for a full workspace or release
audit. The checker does not fetch repositories or contact accounts.

To change a shared implementation:

1. Edit its canonical file and run the owning product's relevant tests.
2. Review and copy only that file to its listed destinations; run their relevant tests.
   Do not copy app, service, provider, or product skill files.
3. Run `python3 bin/check-shared-support --record agent_skill.rs` (substitute the
   changed group name, or list several). Only checkouts containing those groups
   must be present: a `recall_client.rs` change does not need Omacloud.
   This refuses differing source copies and checker code, and updates only the
   participating `shared-support.json` records. It never overwrites product source.
4. Run the affected products' `bin/check` (use `--require-all` on the shared
   checker for a full workspace audit), review the diffs, and include each
   updated manifest with its product's source change.

Changing the checker itself follows the same explicit copy/review process;
copy the canonical script to all five repositories before normal checks.
Checker code drift is reported as `Checker sync mismatch`; support file drift
is reported separately as a product source copy/digest mismatch.
`icloud-for-omarchy/tests/test_shared_support.py` tests drift detection, standalone
checks, missing files and digest recording using disposable fixture checkouts.

Cloud Tasks, which shared Python support files, was retired on 2026-11-14 for
`icloud-reminders` in icloud-for-omarchy. Cloud Contacts was retired the same
day and came back on 2026-11-18 as a Rust app that shows iCloud and Google
contacts side by side; it shares `agent_skill.rs` again.
