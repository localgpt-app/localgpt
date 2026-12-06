//! Milestone 0 of LocalGPT Camera: the device check app (README.md).
//!
//! It runs on iOS. Built for the Mac this binary only says how to run it;
//! `src/bin/bundle.rs` builds it for the simulator or a phone and starts it,
//! and `src/bin/listener.rs` is the Mac's side.

#[cfg(target_os = "ios")]
mod ios;

fn main() {
    #[cfg(target_os = "ios")]
    ios::run();
    #[cfg(not(target_os = "ios"))]
    eprintln!(
        "The check app runs on iOS. From spikes/phone-check, `cargo run --bin listener` starts the \
         Mac's side, and `cargo run -- device` puts the app on a connected iPhone (README.md)."
    );
}
