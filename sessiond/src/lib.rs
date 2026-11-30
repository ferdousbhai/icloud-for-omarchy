//! The daemon's modules, shared by its two binaries: `icloud-sessiond`
//! (src/main.rs, which is also the `icloud-session` CLI) and the sign-in
//! window.

mod agent_skill;
pub mod apple;
pub mod cli;
pub mod cookies;
pub mod crash;
pub mod daemon;
pub mod files;
mod leave;
mod old_profile;
pub mod secrets;
pub mod signin;
