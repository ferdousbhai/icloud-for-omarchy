# iCloud Notes & Reminders

## Notes: `icloud notes` (vault `~/Documents/Notes`)

Always use `icloud notes` (not raw file edits or `icloud-notes-sync`). `NOTE` = vault path (`Groceries.md`, `Trips/Kyoto.md`), `apple-note-id`, or unique title. `F` = folder path (`""` All Notes, `.` default Notes folder at vault root; `.` cannot be renamed, deleted, or hold subfolders).

- Read: `status`, `folder list`, `list [--folder F] [--flag conflict] [--limit N]`, `show NOTE` (`.body`, line 1 is title), `search QUERY`.
- Write: `add TITLE [--folder F] [--body T|--file P|--stdin]`, `edit NOTE --body T [--append] [--yes]`, `edit NOTE --title T`, `edit NOTE --folder F`, `edit NOTE --toggle LINE`, `delete NOTE --yes`, `attachment add NOTE FILE`, `attachment delete NOTE FILE --yes`, `folder add|edit|delete --yes`, `export NOTE` (PDF). Leading dots and folders named `attachments` are refused.
- Open: `open PATH` (path with `.md`; only when asked).
- Conflicts: `show` -> `.conflicts[i].local|remote`; `resolve NOTE --choices local,remote,both,...` or `--keep local`; unreadable markers (`.conflicts_unreadable`): `recover NOTE --strip|--synced` (auto-backs up). Ask the user when resolution is non-obvious.
- **Commit when you finish:** pulling is automatic, but nothing you change reaches iCloud until it is committed. End a piece of work with one `commit NOTE... -m "WHY"`: name the notes and folders you changed (also deleted or moved ones), and say why in a line. It syncs too. Leave changes you did not make uncommitted (`status` -> `.uncommitted`; `commit --dry-run` previews) unless the user asks. For a single change, `--push` commits and syncs. No `.sync` in the answer: the open Notes window sends it within a minute. Exit `1` with `.refused` (`.sync.refused` after `--push`): Apple Notes cannot hold that text as written; fix `.refused[].reason` and commit again.
- **Write what Apple Notes can hold:** `#`, `##` and `###` headings, paragraphs, bulleted, numbered and `- [ ]` lists (nested too), `>` quotes, fenced code, **bold**, *italic*, ~~strikethrough~~, `<u>underline</u>`, links, tables (`|` at both ends, same cell count, blank line above/below, plain text in cells). Not: `---` rules (leave a blank line), `####`+, HTML, footnotes, `[name]: url` definitions, or code/quote/heading/table inside a list item. Inline code, web images, and footnote marks show as typed. `add`/`edit` return `.problems` (`line`, `text`, `problem`, `instead`); `check [NOTE...]` checks all uncommitted files (exit `1` if any). In a note the user wrote, show `.problems` and ask before changing their text.
- History: `git -C ~/Documents/Notes/.icloud-notes/history.git log -p -- "Work/Plan.md"` (read-only; authors `this computer` and `iCloud`).
- Sync: `sync` (`--dry-run`, `--only pull`), `clone`, `history NOTE [--records]`, `diff NOTE REF`, `revert NOTE --yes`.
- Guardrails: `too_many_deletions` -> show `commit --dry-run`, run `commit --yes` only on approval. `vault_busy` -> Notes window holds the lock (reads, `check`, `commit` still work). Dropping an attachment link in `edit` requires `--yes`. Leave embed markers and attachment links intact. `guardrail` -> never `--force`, use `resolve`.
- Leaving iCloud (`icloud notes|reminders|drive|photos leave --yes` or `icloud leave [apps...] --yes`): permanent on this machine. Run ONLY when the user explicitly asks to leave iCloud for that exact app (needs Omacloud).

Limits: no pinning, locking, sharing, tags/mentions, Quick Notes, drawings/scans, shared-note attachments, moving attachments, taking a table out of a note, or reordering table rows/columns. Remote changes arrive every ~1 min (active) or 15 min (closed).

## Reminders: `icloud reminders`

Read cached state offline: `list [--list NAME] [--done|--include-done] [--flagged] [--due-before WHEN] [--due-after WHEN] [--limit N]` (open, soonest first; today = `--due-after today --due-before tomorrow`), `search WORDS`, `show ID`, `lists list`, `open ID` (only when asked).
Single writes hit iCloud immediately: `add TITLE --list NAME [--due WHEN] [--notes T] [--priority high|medium|low] [--flagged] [--tag T] [--parent ID]`, `edit ID [--title T] [--due WHEN|--no-due] [--done|--undone] ...`, `delete ID --yes`, `lists add|edit|delete --yes`.

For bulk edits, edit `~/Documents/Reminders/<List>.md` (read right before editing):

```markdown
# Groceries

- [ ] Milk #dairy 🚩 ⏫ 🔁 every week 📅 2026-11-18 09:00
    Oat, 2 cartons
    - [ ] A subtask
- [x] Eggs ✅ 2026-11-16
```

- `- [ ]` open, `- [x]` completed; new plain lines add reminders; indented text = notes; indented checkbox = subtask.
- Marks order: `#tags`, `🚩`, priority (`⏫`/`🔼`/`🔽`), `🔁 ...` (read-only), `📅 WHEN` (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `today`/`tomorrow`, `HH:MM`, `+30m`/`+2h`/`+3d`; delete to clear), `✅ DATE` (read-only). `## Section` headings are read-only.
- Delete in files: prefer `- [-] Exact Title` (requires unique exact title). Removing >3 lines that are also >50% of a list is refused and restored.
- List files: filename = list name (`# Heading` ignored). New `NAME.md` creates a list after 10 s quiet; delete removes list only if absent across two runs >=50 s apart, sole deletion, not last list, and not shared.
- File edits auto-sync within ~1 min; flush with `icloud reminders --quiet sync` and inspect `.folder` (`restored`/`warnings` non-empty -> exit 1).

Limits: groups, sections, repeats, alerts are read-only; reordering isn't preserved; files omit items completed >7 days ago. `watch` streams due items as JSONL.
