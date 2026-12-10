//! The daemon's modules, shared by its two binaries: `icloud-sessiond`
//! (src/main.rs) and the sign-in window, and the `icloud auth`, `icloud skill`
//! and `icloud leave` commands (src/cli.rs) the `icloud` binary mounts.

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
