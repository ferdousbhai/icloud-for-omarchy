//! The daemon's modules, shared by its two binaries: `icloud-sessiond`
//! (`cli/src/bin/icloud-sessiond.rs`) and `icloud-session-signin`, plus the
//! `icloud auth`, `icloud skill` and `icloud leave` commands (`src/cli.rs`)
//! mounted by `icloud`.

mod agent_skill;
pub mod apple;
pub mod cli;
pub mod cookies;
pub mod crash;
pub mod daemon;
pub mod files;
pub mod leave;
pub mod notify;
mod old_profile;
pub mod secrets;
pub mod signin;
