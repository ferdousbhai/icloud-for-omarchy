//! The daemon's modules, shared by `icloud-sessiond` (`cli/src/sessiond_bin.rs`)
//! and `icloud-session-signin` (`cli/src/signin_bin.rs`) — both dispatched via
//! multicall symlinks to `icloud` — plus the `icloud auth`, `icloud skill` and
//! `icloud leave` commands (`src/cli.rs`) mounted by `icloud`.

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
