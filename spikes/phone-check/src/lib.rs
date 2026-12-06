//! Milestone 0 of LocalGPT Camera, the device check (README.md).
//!
//! What builds and is tested on every host lives here: the attitude
//! conversion (design 2.5), contract 3.3's decomposition, the channel
//! (design 8.4), links and addresses, the messages, the phone's blocking
//! client, the listener's core and the check app's screens. The iOS layer
//! (`ios.rs`) and the window are the binary's.

pub mod attitude;
pub mod channel;
pub mod client;
pub mod decompose;
pub mod link;
pub mod listener;
pub mod platform;
pub mod retry;
pub mod ui;
pub mod wire;
