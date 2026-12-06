//! `icloud-mail`: see `icloud_mail::cli`. From cloud-mail v0.9.0 `crates/cloudmail/src/main.rs`.

fn main() {
    std::process::exit(icloud_mail::cli::run().into());
}
