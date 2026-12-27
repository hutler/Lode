//! Lode Desk, the Lode desktop client.
//!
//! The app is a Slint window ([`app`]) over [`desk::Desk`], which runs `lode-ops`
//! operations and returns the same JSON documents `lode <command> --json` prints. Operations
//! open the workspace only while they run, so `lode` and editor plugins work next to the app.
//! One copy runs per user ([`instance`]); `lode://` links ([`links`]) reach it from the
//! system, and it updates itself from the project's releases ([`update`]).

// `deny`, not `forbid`: the code Slint generates for the screens allows itself `unsafe`.
#![deny(unsafe_code)]

pub mod app;
mod asset_preview;
pub mod branches;
pub mod changes;
pub mod desk;
pub mod diffs;
pub mod history;
pub mod instance;
pub mod links;
pub mod merge;
mod shnir;
pub mod team;
pub mod update;
pub mod validation;
pub mod views;
pub mod watch;
