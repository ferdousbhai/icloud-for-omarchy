//! The vault on disk.
//!
//! Originally derived from icloud-md.
//!
//! | module | what |
//! |---|---|
//! | state | the state directory and state.json |
//! | migrate | layout migrations |
//! | base | last-synced bodies (merge bases) |
//! | commits | what is committed here and not in iCloud yet |
//! | gitlog | the vault's history, as a git repository |
//! | history | version snapshots, tracked-file resolution |
//! | epoch | whole-note epochs |
//! | layout | folder tree and note placement |
//! | folders | folder reconciliation and creation |
//! | attachments | attachment files |
//! | pairing | note-id pairing, deferred renames |
//! | local | working-file state, file times, vault root |
//! | spelling | note files of an older Markdown spelling rewritten, once |
//! | rt | clock and randomness (with the differential harness's hooks) |

pub mod attachments;
pub mod base;
pub mod commits;
pub mod epoch;
pub mod folders;
pub mod gitlog;
pub mod history;
pub mod layout;
pub mod local;
pub mod migrate;
pub mod pairing;
pub mod rt;
pub mod spelling;
pub mod state;
