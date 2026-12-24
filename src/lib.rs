//! Shared pure logic and Windows IPC used by the `lotus` CLI and the
//! `lotus-gui` Slint application.

pub mod cli_args;
pub mod cli_target;
pub mod ipc;

#[path = "win/cli_ipc.rs"]
pub mod cli_ipc;
