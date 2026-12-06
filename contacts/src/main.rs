//! `icloud-contacts`: see `icloud_contacts::cli`.

fn main() {
    std::process::exit(icloud_contacts::cli::run().into());
}
