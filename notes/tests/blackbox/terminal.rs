//! What changes on a terminal: text instead of the envelope, and the
//! questions destructive commands ask. The terminal is a pseudo-terminal
//! util-linux's `script` gives the binary, as stdin and stdout both.

use std::process::{Command, Stdio};

use crate::world::World;

/// Runs `icloud notes <args>` on a terminal, typing `typed`. Gives the exit
/// code and what the terminal showed (stdout and stderr together, its line
/// ends as plain newlines).
fn on_a_terminal(w: &World, args: &[&str], typed: &str) -> (i32, String) {
    let mut script = Command::new("script");
    script.args(["--quiet", "--return", "--echo", "never", "--command"]);
    script.arg(w.shell_line(args)).arg("/dev/null");
    script.env_clear().env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh");
    let mut child = script
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("script runs");
    use std::io::Write;
    child.stdin.take().unwrap().write_all(typed.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
    )
}

#[test]
fn a_terminal_gets_text_without_being_asked() {
    let Some(w) = World::seeded() else { return };
    let (code, out) = on_a_terminal(&w, &["status"], "");
    assert_eq!(code, 0);
    assert!(out.starts_with("Vault:       "), "{out}");
    // A failure is the error: and hint: lines.
    assert_eq!(
        on_a_terminal(&w, &["resolve", "nope", "--keep", "local"], ""),
        (
            1,
            "error: no note \"nope\"\nhint: Name the note by its path in the vault (e.g. Groceries.md), or a unique title.\n".into()
        )
    );
    // The flags still pick a machine mode.
    let (code, out) = on_a_terminal(&w, &["status", "--count"], "");
    assert_eq!((code, out.as_str()), (0, "7\n"));
    assert!(
        on_a_terminal(&w, &["--json", "status"], "")
            .1
            .starts_with("{\n    \"ok\": true,")
    );
}

const NOT_COMMITTED: &str = "Not committed: `git commit -m WHY && icloud notes sync` sends it to iCloud.\n";

#[test]
fn attachment_delete_asks_and_takes_only_a_yes() {
    let Some(w) = World::seeded() else { return };
    let question =
        "Remove the attachment pic.png from Work/Pics.md? Once committed, it will be gone on all your devices. [y/N] ";
    for answer in ["n\n", "\n", "maybe\n"] {
        assert_eq!(
            on_a_terminal(&w, &["attachment", "delete", "pics", "pic.png"], answer),
            (1, format!("{question}error: cancelled\n")),
            "{answer:?}"
        );
        assert!(w.read("Work/Pics.md").contains("pic.png"));
    }
    assert_eq!(
        on_a_terminal(&w, &["attachment", "delete", "pics", "pic.png"], "y\n"),
        (
            0,
            format!("{question}Removed the attachment pic.png from Work/Pics.md\n{NOT_COMMITTED}")
        )
    );
    assert!(!w.read("Work/Pics.md").contains("pic.png"));

    // --yes asks nothing; a machine mode cannot ask, terminal or not.
    w.write(
        "Work/Pics.md",
        "---\napple-note-id: id-p\n---\n# Pics\n![pic.png](attachments/pic.png)\n",
    );
    let (code, out) = on_a_terminal(&w, &["--json", "attachment", "delete", "pics", "pic.png"], "y\n");
    assert_eq!(code, 1);
    assert!(
        out.contains("\"code\":\"usage\"") && w.read("Work/Pics.md").contains("pic.png"),
        "{out}"
    );
    assert_eq!(
        on_a_terminal(&w, &["attachment", "delete", "pics", "pic.png", "--yes"], ""),
        (
            0,
            format!("Removed the attachment pic.png from Work/Pics.md\n{NOT_COMMITTED}")
        )
    );
}
