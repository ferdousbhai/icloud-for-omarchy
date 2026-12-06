//! `icloud-calendar`: see `icloud_calendar::cli`.

fn main() {
    std::process::exit(icloud_calendar::cli::run().into());
}
