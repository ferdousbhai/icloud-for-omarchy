//! Standalone `icloud-notes-sync` binary (used by `notes-sync` integration
//! tests and Notes QA stubs; production `icloud` and `icloud-notes-app` link
//! `icloud_notes_sync` directly in-process).

fn main() -> std::process::ExitCode {
    icloud_notes_sync::cli::main()
}
