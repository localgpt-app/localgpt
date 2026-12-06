//! What the check app asks of the operating system. `ios.rs` answers on a
//! phone; [`Memory`] answers in tests and on the Mac.

use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

use crate::wire::Reading;

/// CoreMotion's two Z-vertical reference frames (design 2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// `XArbitraryCorrectedZVertical`: the magnetometer against yaw drift.
    Corrected,
    /// `XArbitraryZVertical`: fewer sensors.
    Plain,
}

impl Frame {
    pub fn name(self) -> &'static str {
        match self {
            Frame::Corrected => "XArbitraryCorrectedZVertical",
            Frame::Plain => "XArbitraryZVertical",
        }
    }

    pub fn other(self) -> Frame {
        match self {
            Frame::Corrected => Frame::Plain,
            Frame::Plain => Frame::Corrected,
        }
    }
}

/// What the device says about itself, for `check.facts`.
#[derive(Clone, Debug, Default)]
pub struct DeviceFacts {
    pub model: String,
    pub os: String,
    /// `+[CMMotionManager authorizationStatus]`, or "absent".
    pub motion_authorization: String,
    pub has_motion: bool,
    /// The reference frames the device offers.
    pub frames: Vec<Frame>,
    /// Samples are made up (a simulator, with `PHONE_CHECK_SYNTHETIC`).
    pub synthetic: bool,
}

/// The app's two life-cycle notifications (design 1.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    WillResignActive,
    DidBecomeActive,
}

pub trait Platform {
    /// The pasteboard's text ("Allow Paste" is the system's).
    fn paste(&mut self) -> Option<String>;
    /// A secret kept for this device only, while unlocked.
    fn secret(&mut self, account: &str) -> Result<Option<Vec<u8>>, String>;
    fn set_secret(&mut self, account: &str, secret: &[u8]) -> Result<(), String>;
    fn delete_secret(&mut self, account: &str);
    /// The app's own file (no secret in it).
    fn load(&mut self) -> Option<String>;
    fn save(&mut self, text: &str);
    fn keep_awake(&mut self, on: bool);
    fn facts(&self) -> DeviceFacts;
    /// Starts device motion in `frame`, else in the frame the device has;
    /// returns the frame used.
    fn start_motion(&mut self, frame: Frame, to: Sender<Reading>) -> Result<Frame, String>;
    fn stop_motion(&mut self);
    fn lifecycle(&mut self) -> Vec<Lifecycle>;
}

/// A platform in memory.
#[derive(Default)]
pub struct Memory {
    pub pasteboard: Option<String>,
    pub secrets: BTreeMap<String, Vec<u8>>,
    pub file: Option<String>,
    pub awake: bool,
    pub facts: DeviceFacts,
    pub motion: Option<Frame>,
    pub events: Vec<Lifecycle>,
}

impl Platform for Memory {
    fn paste(&mut self) -> Option<String> {
        self.pasteboard.clone()
    }
    fn secret(&mut self, account: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.secrets.get(account).cloned())
    }
    fn set_secret(&mut self, account: &str, secret: &[u8]) -> Result<(), String> {
        self.secrets.insert(account.into(), secret.into());
        Ok(())
    }
    fn delete_secret(&mut self, account: &str) {
        self.secrets.remove(account);
    }
    fn load(&mut self) -> Option<String> {
        self.file.clone()
    }
    fn save(&mut self, text: &str) {
        self.file = Some(text.into());
    }
    fn keep_awake(&mut self, on: bool) {
        self.awake = on;
    }
    fn facts(&self) -> DeviceFacts {
        self.facts.clone()
    }
    fn start_motion(&mut self, frame: Frame, _to: Sender<Reading>) -> Result<Frame, String> {
        if !self.facts.has_motion {
            return Err("This device has no motion sensor.".into());
        }
        let frame = if self.facts.frames.contains(&frame) {
            frame
        } else {
            Frame::Plain
        };
        self.motion = Some(frame);
        Ok(frame)
    }
    fn stop_motion(&mut self) {
        self.motion = None;
    }
    fn lifecycle(&mut self) -> Vec<Lifecycle> {
        std::mem::take(&mut self.events)
    }
}
