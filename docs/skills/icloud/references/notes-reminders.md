# iCloud Notes & Reminders

## Notes: `~/Documents/Notes` + `icloud notes`

Notes and folders live as plain Markdown files in `~/Documents/Notes` backed by working-tree Git (`~/Documents/Notes/.git`). Unfiled notes (Apple's default **Notes** folder) sit at the vault root; folders are subdirectories. Keep each note's `apple-note-id` YAML frontmatter block intact, and never start note/folder names with `.` or name a note folder `attachments`.

- **Read, search, edit, organize:** use normal file tools (`rg`, `fd`, read/write/edit, `mv`, `rm`) directly in `~/Documents/Notes`. Line 1 after frontmatter is the `# Title`.
- **History & revert:** `git -C ~/Documents/Notes log -p -- "Work/Plan.md"`, `git -C ~/Documents/Notes diff`, `git -C ~/Documents/Notes checkout -- "Work/Plan.md"`. Window saves and pulled iCloud changes also commit into `~/Documents/Notes/.git` (authors `this computer` and `iCloud`).
- **Check & commit to iCloud:**
  1. Run `icloud notes check [NOTE...]` to verify Apple Notes Markdown compatibility (exits `1` with `{file, line, text, problem, instead}` if unsupported syntax is present).
  2. Commit your edits in Git with a clear reason: `git -C ~/Documents/Notes add <files> && git -C ~/Documents/Notes commit -m "WHY"`.
  3. Push/pull immediately with `icloud notes --quiet sync` (which auto-adopts the Git commit into iCloud's committed queue; the 1-min background timer also adopts and pushes within ~1 min). Leave unrelated dirty files you did not touch uncommitted.
- **Attachments, conflicts, PDF, status:**
  - `icloud notes status` (vault lock, sign-in, `flagged`, `uncommitted`, `unsent`)
  - `icloud notes attachment add NOTE FILE [--push]` · `attachment delete NOTE FILE --yes [--push]`
  - `icloud notes resolve NOTE --keep local|remote|both` (or `--choices local,remote,both,...`)
  - `icloud notes recover NOTE --strip|--synced` (backs up to `.icloud-notes/conflict-backups/` first)
  - `icloud notes export NOTE` (PDF next to note) · `open [PATH.md]` (only when asked) · `clone`
- **Write what Apple Notes can hold:** `#`, `##`, `###` headings, paragraphs, bulleted/numbered/`- [ ]` lists (nested too), `>` quotes, fenced code, **bold**, *italic*, ~~strikethrough~~, `<u>underline</u>`, links, tables (`|` at both ends, same cell count, blank line above/below, plain text in cells). Not: `---` rules (leave a blank line), `####`+, HTML, footnotes, `[name]: url` definitions, or code/quote/heading/table inside a list item.
- **Leaving iCloud (`icloud notes|reminders|drive|photos leave --yes` or `icloud leave [apps...] --yes`):** permanent on this machine. Run ONLY when explicitly asked.

Limits: no pinning, locking, sharing, tags/mentions, Quick Notes, drawings/scans, shared-note attachments, moving attachments, taking a table out of a note, or reordering table rows/columns.

## Reminders: `~/Documents/Reminders` + `icloud reminders`

- **Read, search & bulk-edit:** inspect and edit `~/Documents/Reminders/<List>.md` directly (`rg`, read/edit) and inspect history with `git -C ~/Documents/Reminders log -p` (remote iCloud changes auto-commit with author `iCloud`).
- **Single immediate writes:** `icloud reminders add TITLE --list NAME [--due WHEN] [--notes T] [--priority high|medium|low] [--flagged] [--tag T] [--parent ID]`, `edit ID [--title T] [--due WHEN|--no-due] [--done|--undone] ...`, `delete ID --yes`, `lists list|add|edit|delete --yes`, `status`, `sync`, `watch`, `open ID` (only when asked).

Checklist format in `~/Documents/Reminders/<List>.md` (read right before editing):

```markdown
# Groceries

- [ ] Milk #dairy 🚩 ⏫ 🔁 every week 📅 2026-11-18 09:00
    Oat, 2 cartons
    - [ ] A subtask
- [x] Eggs ✅ 2026-11-16
```

- `- [ ]` open, `- [x]` completed; indented text = notes; indented checkbox = subtask.
- Marks order: `#tags`, `🚩`, priority (`⏫`/`🔼`/`🔽`), `🔁 ...` (read-only), `📅 WHEN` (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, `today`/`tomorrow`, `HH:MM`, `+30m`/`+2h`/`+3d`; delete to clear), `✅ DATE` (read-only). `## Section` headings are read-only.
- Delete in files: prefer `- [-] Exact Title` (requires unique exact title). Removing >3 lines that are >50% of a list is refused and restored.
- Flush file edits immediately with `icloud reminders --quiet sync` (inspect `.folder.restored` / `.folder.warnings`).

Limits: groups, sections, repeats, alerts are read-only; reordering isn't preserved; files omit items completed >7 days ago.
