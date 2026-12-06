//! The check app's screens: one instruction at a time with its button, the
//! live rate, tilt and roll, two sticks and a link field (design 5.1).
//!
//! It builds on every host; `main.rs` runs it in eframe on iOS with the
//! platform of `ios.rs`. `PHONE_CHECK_DRIVE` scripts taps by name for a run
//! without a hand (the simulator cannot be touched from a script):
//! `"4:paste;6:pair;20:done"`, each `seconds:action`, the actions being
//! `paste`, `link=<text>`, `use`, `pair`, `cancel`, `done`, `retry`, `yes`,
//! `no`, `focus`, `type=<text>`, `sticks` (both pushed for two seconds) and
//! `forget`.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{Color32, RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::channel::{Keypair, hex, short_key, unhex};
use crate::client::{self, Command, Event, Handle, ListenerTarget, LocalGptTarget};
use crate::link::{self, Link};
use crate::platform::{Frame, Lifecycle, Platform};
use crate::wire::Reading;

/// The steps of the run sheet (README.md); 16 is the end.
pub const LAST: u32 = 15;

/// What the app keeps in its file: no key, no code, no link.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct Progress {
    pub tag: String,
    pub step: u32,
    /// The listener this phone paired with: its address and public key.
    pub listener: Option<String>,
    pub pin: Option<String>,
    pub device: Option<String>,
    /// Today's LocalGPT's address, after step 14.
    pub localgpt: Option<String>,
    pub record14: Option<Value>,
}

#[derive(Clone, Debug)]
enum Screen {
    Pair,
    Confirm(Link),
    Check,
}

/// Facts kept for `check.facts`.
#[derive(Default)]
struct Facts {
    attempts: u32,
    first_error: Option<String>,
    handshake_ms: Option<u64>,
    first_frame_ms: Option<u64>,
}

pub struct CheckApp<P: Platform> {
    platform: P,
    progress: Progress,
    screen: Screen,
    link_text: String,
    focus_link: bool,
    /// The listener's link as pasted, in memory only (step 3 compares).
    pasted: Option<String>,
    error: Option<String>,
    net: Sender<Command>,
    events: Receiver<Event>,
    shared: Handle,
    readings: Sender<Reading>,
    status: String,
    connected: bool,
    stopped: bool,
    strikes: u32,
    verdicts: Vec<String>,
    facts: Facts,
    facts_sent: bool,
    frame: Option<Frame>,
    motion_error: Option<String>,
    /// The sub-step within steps 9, 10, 13, 14 and 15.
    sub: u32,
    timer: Option<Instant>,
    away: Option<Instant>,
    welcomed_at: Option<Instant>,
    started: Instant,
    keys: Option<Keypair>,
    record15: Option<Value>,
    gpu_inter_stage: Option<u32>,
    drive: Vec<(f64, String)>,
    drive_text: Vec<String>,
    drive_sticks_until: Option<Instant>,
    sticks: Sticks,
}

/// Two sticks, each owned by the finger that touched it first.
#[derive(Default)]
struct Sticks {
    left: [f32; 2],
    right: f32,
    left_touch: Option<u64>,
    right_touch: Option<u64>,
    pointer_on: Option<bool>,
}

fn account_listener(addr: &str) -> String {
    format!("listener {addr}")
}

fn account_localgpt(addr: &str) -> String {
    format!("localgpt {addr}")
}

impl<P: Platform> CheckApp<P> {
    pub fn new(mut platform: P) -> Self {
        let shared: Handle = Default::default();
        let (readings, reading_rx) = channel();
        let (net, events) = client::spawn(shared.clone(), reading_rx);
        let mut progress: Progress = platform
            .load()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if progress.tag.is_empty() {
            let mut b = [0u8; 2];
            let _ = getrandom::fill(&mut b);
            progress.tag = hex(&b);
        }
        if progress.step == 0 {
            progress.step = 1;
        }
        let drive = std::env::var("PHONE_CHECK_DRIVE")
            .map(|d| parse_drive(&d))
            .unwrap_or_default();
        let mut app = Self {
            platform,
            progress,
            screen: Screen::Pair,
            link_text: String::new(),
            focus_link: false,
            pasted: None,
            error: None,
            net,
            events,
            shared,
            readings,
            status: String::new(),
            connected: false,
            stopped: false,
            strikes: 0,
            verdicts: Vec::new(),
            facts: Facts::default(),
            facts_sent: false,
            frame: None,
            motion_error: None,
            sub: 0,
            timer: None,
            away: None,
            welcomed_at: None,
            started: Instant::now(),
            keys: None,
            record15: None,
            gpu_inter_stage: None,
            drive,
            drive_text: Vec::new(),
            drive_sticks_until: None,
            sticks: Sticks::default(),
        };
        app.save();
        app.platform.keep_awake(true);
        app.start_motion(Frame::Corrected);
        app.resume();
        app
    }

    /// The GPU's `max_inter_stage_shader_variables`, for the facts.
    pub fn set_gpu_limit(&mut self, limit: u32) {
        self.gpu_inter_stage = Some(limit);
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    fn save(&mut self) {
        if let Ok(text) = serde_json::to_string_pretty(&self.progress) {
            self.platform.save(&text);
        }
    }

    fn start_motion(&mut self, frame: Frame) {
        self.platform.stop_motion();
        match self.platform.start_motion(frame, self.readings.clone()) {
            Ok(f) => {
                self.frame = Some(f);
                self.motion_error = None;
            }
            Err(e) => {
                self.frame = None;
                self.motion_error = Some(e);
            }
        }
    }

    /// The listener this phone paired with, its address and pin.
    fn paired(&self) -> Option<(std::net::SocketAddr, [u8; 32])> {
        let addr = self.progress.listener.as_deref()?.parse().ok()?;
        let pin = unhex::<32>(self.progress.pin.as_deref()?)?;
        Some((addr, pin))
    }

    fn name(&self) -> String {
        format!(
            "LocalGPT Camera check ({} {})",
            self.platform.facts().model,
            self.progress.tag
        )
    }

    /// At launch, or back from the home screen: carry on where it was.
    fn resume(&mut self) {
        let Some((addr, _)) = self.paired() else {
            self.screen = Screen::Pair;
            return;
        };
        self.screen = Screen::Check;
        if self.keys.is_none() {
            match self.platform.secret(&account_listener(&addr.to_string())) {
                Ok(Some(bytes)) if bytes.len() == 32 => {
                    let mut k = [0u8; 32];
                    k.copy_from_slice(&bytes);
                    self.keys = Some(Keypair::from_private(k));
                }
                Ok(_) => {
                    self.error = Some(
                        "This phone's key is gone from the Keychain: forget and pair again.".into(),
                    );
                    return;
                }
                Err(e) => {
                    self.error = Some(format!(
                        "The Keychain refused to read this phone's key: {e}"
                    ));
                    return;
                }
            }
        }
        if self.progress.step == 15 && self.record15.is_none() {
            self.run_step15();
        } else if self.progress.step <= LAST && !(self.progress.step == 14 && self.sub == 1) {
            self.connect(None);
        }
    }

    fn connect(&mut self, code: Option<String>) {
        let (Some((addr, pin)), Some(keys)) = (self.paired(), self.keys.clone()) else {
            return;
        };
        self.status = format!("Connecting to {addr}…");
        let _ = self.net.send(Command::Listener(ListenerTarget {
            addr,
            pin,
            keys,
            pair_code: code,
            name: self.name(),
        }));
    }

    fn send(&self, v: Value) {
        let _ = self.net.send(Command::Send(v));
    }

    fn mark(&self, step: u32, extra: Value) {
        let mut v = json!({"t": "check.step", "step": step, "seq": self.shared.lock().expect("shared").live.last_seq});
        if let (Some(map), Some(more)) = (v.as_object_mut(), extra.as_object()) {
            for (k, x) in more {
                map.insert(k.clone(), x.clone());
            }
        }
        self.send(v);
    }

    fn advance(&mut self) {
        self.progress.step += 1;
        self.sub = 0;
        self.timer = None;
        self.save();
    }

    fn handle_link(&mut self, text: &str) {
        self.error = None;
        match link::parse(text) {
            Ok(Link::Browser { addr, code }) if self.progress.step == 14 => {
                self.mark(14, json!({"phase": "start"}));
                let _ = self.net.send(Command::Disconnect);
                self.progress.localgpt = Some(addr.to_string());
                self.save();
                self.sub = 1;
                self.status = format!("Pairing with LocalGPT at {addr}…");
                let _ = self.net.send(Command::LocalGpt(LocalGptTarget {
                    addr,
                    code: Some(code),
                    key: None,
                    name: self.name(),
                }));
            }
            Ok(Link::Browser { .. }) => {
                self.error = Some(
                    "That is today's LocalGPT link: it is for step 14. Paste the listener's link."
                        .into(),
                );
            }
            Ok(link @ Link::Camera { .. }) => {
                if self.paired().is_some() {
                    self.error =
                        Some("This phone is already paired: Forget first to pair again.".into());
                } else {
                    self.pasted = Some(text.trim().to_string());
                    self.screen = Screen::Confirm(link);
                }
            }
            Err(e) => self.error = Some(e.words()),
        }
    }

    /// Pair, on the Confirm screen: the key pair is made and kept before
    /// `pair` is sent; the code stays in memory.
    fn pair(&mut self, link: Link) {
        let Link::Camera { addr, code, key } = link else {
            return;
        };
        let keys = Keypair::generate();
        if let Err(e) = self
            .platform
            .set_secret(&account_listener(&addr.to_string()), &keys.private)
        {
            self.error = Some(format!("The Keychain refused this phone's key: {e}"));
            self.screen = Screen::Pair;
            return;
        }
        self.keys = Some(keys);
        self.progress.listener = Some(addr.to_string());
        self.progress.pin = Some(hex(&key));
        self.progress.step = 1;
        self.save();
        self.screen = Screen::Check;
        self.connect(Some(code));
    }

    fn forget(&mut self) {
        let _ = self.net.send(Command::Disconnect);
        if let Some(addr) = self.progress.listener.clone() {
            self.platform.delete_secret(&account_listener(&addr));
        }
        if let Some(addr) = self.progress.localgpt.clone() {
            self.platform.delete_secret(&account_localgpt(&addr));
        }
        let tag = self.progress.tag.clone();
        self.progress = Progress {
            tag,
            step: 1,
            ..Default::default()
        };
        self.keys = None;
        self.sub = 0;
        self.verdicts.clear();
        self.stopped = false;
        self.screen = Screen::Pair;
        self.save();
    }

    fn run_step15(&mut self) {
        let Some(addr) = self.progress.localgpt.clone() else {
            self.error = Some("Step 14 did not reach LocalGPT; forget and start again.".into());
            return;
        };
        let key = match self.platform.secret(&account_localgpt(&addr)) {
            Ok(Some(k)) => String::from_utf8_lossy(&k).into_owned(),
            Ok(None) => {
                self.error = Some("LocalGPT's key is gone from the Keychain.".into());
                return;
            }
            Err(e) => {
                self.error = Some(format!("The Keychain refused to read LocalGPT's key: {e}"));
                return;
            }
        };
        let Ok(sock) = addr.parse() else { return };
        self.sub = 1;
        self.status = format!("Saying hello to LocalGPT at {addr} with the key read back…");
        let _ = self.net.send(Command::LocalGpt(LocalGptTarget {
            addr: sock,
            code: None,
            key: Some(key),
            name: self.name(),
        }));
    }

    fn facts(&self) -> Value {
        let d = self.platform.facts();
        json!({
            "model": d.model,
            "os": d.os,
            "motion_authorization": d.motion_authorization,
            "has_motion": d.has_motion,
            "synthetic_samples": d.synthetic,
            "frames": d.frames.iter().map(|f| f.name()).collect::<Vec<_>>(),
            "frame_in_use": self.frame.map(|f| f.name()),
            "gpu_max_inter_stage_shader_variables": self.gpu_inter_stage,
            "first_frame_ms": self.facts.first_frame_ms,
            "attempts": self.facts.attempts,
            "first_error": self.facts.first_error,
            "handshake_ms": self.facts.handshake_ms,
            "tag": self.progress.tag,
        })
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Connecting { attempt } => {
                self.status = format!("Connecting (attempt {attempt})…");
            }
            Event::Strike { strikes } => {
                self.strikes = strikes;
                self.status =
                    format!("The computer could not read this phone's handshake ({strikes} of 3).");
            }
            Event::Stopped => {
                self.stopped = true;
                let addr = self.progress.listener.clone().unwrap_or_default();
                self.status =
                    format!("The computer at {addr} isn't the one this phone paired with.");
            }
            Event::NoAnswer {
                failures,
                error,
                stale,
            } => {
                let addr = self.progress.listener.clone().unwrap_or_default();
                self.status = if stale {
                    format!("Can't reach the computer at {addr}: paste a fresh link. ({error})")
                } else {
                    format!(
                        "Can't reach the computer at {addr}. Is the listener running? Is Local Network on for this app in Settings? ({failures}: {error})"
                    )
                };
            }
            Event::Welcome {
                device,
                handshake_ms,
                attempts,
                first_error,
                paired_now,
                ..
            } => {
                self.connected = true;
                self.welcomed_at = Some(Instant::now());
                self.status = format!("Connected over the channel (handshake {handshake_ms} ms).");
                self.facts.attempts += attempts;
                if self.facts.first_error.is_none() {
                    self.facts.first_error = first_error.clone();
                }
                self.facts.handshake_ms = Some(handshake_ms);
                if paired_now {
                    self.progress.device = Some(device);
                    self.save();
                }
                if !self.facts_sent {
                    self.facts_sent = true;
                    self.send(json!({"t": "check.facts", "facts": self.facts()}));
                }
                match self.progress.step {
                    1 if paired_now => {
                        self.send(json!({"t": "check.step", "step": 1, "attempts": attempts, "first_error": first_error, "handshake_ms": handshake_ms}));
                        self.advance();
                    }
                    2 if self.stopped => {
                        self.send(json!({"t": "check.step", "step": 2, "strikes": self.strikes, "stopped": true}));
                        self.stopped = false;
                        self.strikes = 0;
                        self.advance();
                    }
                    15 if self.record15.is_some() => {
                        self.send(json!({
                            "t": "check.record",
                            "step14": self.progress.record14,
                            "step15": self.record15,
                            "listener_key": "keychain",
                        }));
                        self.advance();
                    }
                    _ => {}
                }
            }
            Event::Denied { reason, why } => {
                self.connected = false;
                self.status = why;
                if reason == "unknown" {
                    self.status = "This computer forgot this phone: paste a new link.".into();
                }
            }
            Event::Lost(why) => {
                self.connected = false;
                if !self.stopped {
                    self.status = format!("Connection lost: reconnecting. ({why})");
                }
            }
            Event::Message(v) => {
                if v["t"] == "check.verdict" {
                    let mark = if v["pass"] == true {
                        "passes"
                    } else if v["recorded"] == true {
                        "recorded"
                    } else {
                        "FAILS"
                    };
                    self.verdicts.push(format!(
                        "Step {} {mark}: {}",
                        v["step"],
                        v["why"].as_str().unwrap_or_default()
                    ));
                }
            }
            Event::LocalGpt(report) => {
                match self.progress.step {
                    14 => {
                        if let (Some(key), Some(addr)) =
                            (&report.new_key, self.progress.localgpt.clone())
                            && let Err(e) = self
                                .platform
                                .set_secret(&account_localgpt(&addr), key.as_bytes())
                        {
                            self.error = Some(format!("The Keychain refused LocalGPT's key: {e}"));
                        }
                        self.status = if report.ok {
                            "LocalGPT paired, welcomed this phone and sent its snapshot.".into()
                        } else {
                            format!(
                                "LocalGPT: {}",
                                report
                                    .record
                                    .get("error")
                                    .or(report.record["pair"].get("why"))
                                    .unwrap_or(&json!("did not finish"))
                            )
                        };
                        self.progress.record14 = Some(report.record);
                        self.advance();
                    }
                    15 => {
                        self.record15 = Some(report.record);
                        self.status = "LocalGPT answered; reconnecting to the listener with the key read back…".into();
                        self.connect(None);
                    }
                    _ => {}
                }
            }
        }
    }

    fn lifecycle(&mut self, event: Lifecycle) {
        match event {
            Lifecycle::WillResignActive => {
                // Apple: stop the sensor when the app deactivates; the socket
                // closes and the return makes a fresh handshake.
                self.platform.stop_motion();
                let _ = self.net.send(Command::Disconnect);
                self.connected = false;
                self.away = Some(Instant::now());
                self.save();
            }
            Lifecycle::DidBecomeActive => {
                if self.away.is_some() {
                    self.start_motion(self.frame.unwrap_or(Frame::Corrected));
                    if self.progress.step == 13 {
                        self.sub = 1;
                    }
                    self.resume();
                }
            }
        }
    }

    /// Called every frame, before drawing.
    pub fn tick(&mut self, first_frame: bool) {
        if first_frame && self.facts.first_frame_ms.is_none() {
            self.facts.first_frame_ms = Some(self.started.elapsed().as_millis() as u64);
        }
        for event in self.platform.lifecycle() {
            self.lifecycle(event);
        }
        while let Ok(event) = self.events.try_recv() {
            self.on_event(event);
        }
        // Step 13: two seconds after the return's welcome, so its first
        // samples have gone.
        if self.progress.step == 13
            && self.sub == 1
            && self.connected
            && self
                .welcomed_at
                .is_some_and(|t| t.elapsed() > Duration::from_secs(2))
        {
            let away_ms = self.away.map(|t| t.elapsed().as_millis() as u64);
            self.mark(13, json!({"away_ms": away_ms}));
            self.advance();
        }
        // Step 9's timers: 30 s in each frame.
        if self.progress.step == 9
            && let Some(t) = self.timer
            && t.elapsed() >= Duration::from_secs(30)
        {
            let frames = self.platform.facts().frames;
            let current = self.frame.unwrap_or(Frame::Corrected);
            if self.sub == 1 && frames.contains(&current.other()) {
                self.start_motion(current.other());
                self.mark(
                    9,
                    json!({"phase": "switch", "frame": self.frame.map(|f| f.name())}),
                );
                self.sub = 2;
                self.timer = Some(Instant::now());
            } else {
                self.mark(9, json!({"phase": "end"}));
                self.advance();
            }
        }
        self.run_drive();
        let mut s = self.shared.lock().expect("shared");
        let held = self.drive_sticks_until.is_some_and(|t| Instant::now() < t);
        s.sticks = if held {
            [0.6, -0.5, 0.4]
        } else {
            [
                self.sticks.left[0] as f64,
                -self.sticks.right as f64,
                -self.sticks.left[1] as f64,
            ]
        };
    }

    fn run_drive(&mut self) {
        let now = self.started.elapsed().as_secs_f64();
        while self.drive.first().is_some_and(|(at, _)| *at <= now) {
            let (_, action) = self.drive.remove(0);
            self.act(&action);
        }
    }

    /// One tap, by name (the drive script; the buttons call the same).
    fn act(&mut self, action: &str) {
        let (name, arg) = action.split_once('=').unwrap_or((action, ""));
        match name {
            "paste" => self.paste(),
            "link" => self.link_text = arg.to_string(),
            "use" => {
                let text = self.link_text.clone();
                self.handle_link(&text);
            }
            "pair" => {
                if let Screen::Confirm(link) = self.screen.clone() {
                    self.pair(link);
                }
            }
            "cancel" => self.screen = Screen::Pair,
            "done" => self.done(),
            "retry" => self.retry(),
            "yes" | "no" => {
                if self.progress.step == 12 {
                    self.mark(12, json!({"answer": name}));
                    self.advance();
                }
            }
            "focus" => self.focus_link = true,
            "type" => self.drive_text.push(arg.to_string()),
            "sticks" => self.drive_sticks_until = Some(Instant::now() + Duration::from_secs(2)),
            "forget" => self.forget(),
            _ => {}
        }
    }

    /// Text the drive script types, as keyboard input into the focused field.
    pub fn drive_input(&mut self, raw: &mut egui::RawInput) {
        for text in self.drive_text.drain(..) {
            raw.events.push(egui::Event::Text(text));
        }
    }

    fn paste(&mut self) {
        match self.platform.paste() {
            Some(text) => {
                self.link_text = text.trim().to_string();
                self.handle_link(&text);
            }
            None => {
                self.error =
                    Some("The pasteboard has no text: copy the link on the Mac first.".into())
            }
        }
    }

    fn retry(&mut self) {
        self.stopped_retry();
    }

    fn stopped_retry(&mut self) {
        let _ = self.net.send(Command::Retry);
        self.status = "Retrying…".into();
    }

    /// The step's button.
    fn done(&mut self) {
        let step = self.progress.step;
        match step {
            2 => {
                self.mark(2, json!({"phase": "start"}));
                let _ = self.net.send(Command::Disconnect);
                self.connect(None);
            }
            3 => {
                let typed = self.link_text.trim().to_string();
                let expected = self.pasted.clone().unwrap_or_else(|| {
                    format!(
                        "http://{}/#camera=",
                        self.progress.listener.clone().unwrap_or_default()
                    )
                });
                let matches = !typed.is_empty()
                    && (expected.starts_with(&typed) || typed.starts_with(&expected));
                self.mark(
                    3,
                    json!({"typed": typed.chars().count(), "matches": matches}),
                );
                self.link_text.clear();
                self.advance();
            }
            4..=8 | 11 => {
                self.mark(step, json!({}));
                self.advance();
            }
            9 => {
                if self.sub == 0 {
                    self.mark(
                        9,
                        json!({"phase": "start", "frame": self.frame.map(|f| f.name())}),
                    );
                    self.sub = 1;
                    self.timer = Some(Instant::now());
                }
            }
            10 => {
                let frame = self.frame.map(|f| f.name());
                match self.sub {
                    0 => self.mark(10, json!({"phase": "aim", "frame": frame})),
                    1 => {
                        self.mark(10, json!({"phase": "back", "frame": frame}));
                        let other = self.frame.unwrap_or(Frame::Corrected).other();
                        if self.platform.facts().frames.contains(&other) {
                            self.start_motion(other);
                        } else {
                            // One frame only: nothing to compare.
                            self.sub = 3;
                        }
                    }
                    2 => self.mark(10, json!({"phase": "aim2", "frame": frame})),
                    _ => {
                        if self.sub == 3 {
                            self.mark(10, json!({"phase": "back2", "frame": frame}));
                        }
                    }
                }
                self.sub += 1;
                if self.sub >= 4 {
                    self.start_motion(Frame::Corrected);
                    self.advance();
                }
            }
            _ => {}
        }
    }

    /// Draws the app into `ui` and handles its taps.
    pub fn ui(&mut self, ui: &mut Ui) {
        // The notch and the home indicator.
        ui.add_space(44.0);
        let screen = self.screen.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("LocalGPT Camera: device check");
            match screen {
                Screen::Pair => self.pair_screen(ui),
                Screen::Confirm(link) => self.confirm_screen(ui, link),
                Screen::Check => self.check_screen(ui),
            }
            if let Some(e) = &self.error {
                ui.add_space(8.0);
                ui.label(RichText::new(e).color(Color32::from_rgb(255, 140, 120)));
            }
            ui.add_space(40.0);
        });
    }

    fn link_field(&mut self, ui: &mut Ui) {
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.link_text)
                .hint_text("http://…")
                .desired_width(f32::INFINITY),
        );
        if self.focus_link {
            response.request_focus();
            self.focus_link = false;
        }
    }

    fn pair_screen(&mut self, ui: &mut Ui) {
        ui.label("On the Mac: run the listener, then copy the link it prints.");
        ui.add_space(8.0);
        if ui.button(RichText::new("Paste link").size(22.0)).clicked() {
            self.paste();
        }
        ui.add_space(8.0);
        ui.label("Or type it:");
        self.link_field(ui);
        if ui.button("Use this link").clicked() {
            let text = self.link_text.clone();
            self.handle_link(&text);
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new("iOS asks to Allow Paste, then for Local Network access, then perhaps for Motion. Allow each.")
                .small(),
        );
        ui.label(RichText::new(format!("This phone's tag: {}", self.progress.tag)).small());
    }

    fn confirm_screen(&mut self, ui: &mut Ui, link: Link) {
        let Link::Camera { addr, key, .. } = &link else {
            return;
        };
        ui.label(format!(
            "Pair with the computer at {}? Its key is {}: check that the listener shows the same.",
            addr.ip(),
            short_key(key)
        ));
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Pair").size(22.0)).clicked() {
                self.pair(link.clone());
            }
            if ui.button(RichText::new("Cancel").size(22.0)).clicked() {
                self.screen = Screen::Pair;
                self.pasted = None;
            }
        });
    }

    fn check_screen(&mut self, ui: &mut Ui) {
        let addr = self.progress.listener.clone().unwrap_or_default();
        let key = self
            .progress
            .pin
            .as_deref()
            .and_then(unhex::<32>)
            .map(|k| short_key(&k))
            .unwrap_or_default();
        ui.label(
            RichText::new(format!(
                "Computer {addr}, key {key}, this phone {}",
                self.progress.tag
            ))
            .small(),
        );
        ui.label(&self.status);
        if self.stopped {
            ui.label("On the Mac, type k and Return in the listener again (its own key comes back), then tap Retry.");
            if ui.button(RichText::new("Retry").size(22.0)).clicked() {
                self.retry();
            }
        }
        ui.separator();
        self.live(ui);
        ui.separator();
        let step = self.progress.step;
        if step > LAST {
            ui.heading("Done");
            ui.label("Forget the check app's device in LocalGPT's Phone panel, then send back phone-check-log.jsonl from the Mac (read it first).");
        } else {
            ui.label(RichText::new(format!("Step {step} of {LAST}")).strong());
            ui.label(RichText::new(self.instruction()).size(18.0));
            self.step_controls(ui);
        }
        ui.separator();
        self.sticks_ui(ui);
        ui.separator();
        ui.label("Link field (step 3):");
        self.link_field(ui);
        if !self.verdicts.is_empty() {
            ui.separator();
            for v in self.verdicts.iter().rev().take(6) {
                ui.label(RichText::new(v).small());
            }
        }
        ui.add_space(12.0);
        if ui.button("Forget this computer").clicked() {
            self.forget();
        }
    }

    fn live(&self, ui: &mut Ui) {
        if let Some(e) = &self.motion_error {
            ui.label(RichText::new(e).strong());
            return;
        }
        let live = self.shared.lock().expect("shared").live.clone();
        ui.label(format!(
            "rate {:.0}/s   tilt {:.1}   roll {:.1}   screen {}   {}",
            live.rate,
            live.tilt,
            live.roll,
            live.screen,
            self.frame.map(|f| f.name()).unwrap_or("")
        ));
    }

    fn instruction(&self) -> String {
        match (self.progress.step, self.sub) {
            (1, _) => "Pairing over the channel…".into(),
            (2, _) => "On the Mac, type k and press Return in the listener. Then tap Done here.".into(),
            (3, _) => "Tap the link field below and type the listener's link with the on-screen keyboard, at least its first ten characters. Then tap Done.".into(),
            (4, _) => "Hold the phone level in landscape, camera away from you. Tap Done.".into(),
            (5, _) => "Turn it to the other landscape side, level. Tap Done.".into(),
            (6, _) => "From step 4's pose, tilt the camera up about 30°. Tap Done.".into(),
            (7, _) => "From step 4's pose, turn left about 90°. Tap Done.".into(),
            (8, _) => "From step 4's pose, tip the upper edge to the left about 20°. Tap Done.".into(),
            (9, 0) => "Lay the phone flat on a table, screen up, and tap Start. Then leave it untouched for a minute.".into(),
            (9, s) => {
                let left = self.timer.map(|t| 30u64.saturating_sub(t.elapsed().as_secs())).unwrap_or(30);
                format!("Leave it untouched: {left} s left in this frame ({} of 2).", s)
            }
            (10, 0) | (10, 2) => "Hold it in landscape aimed at a mark (a door frame). Tap Aimed.".into(),
            (10, _) => "Turn round once, slowly, on the spot, until it aims at the mark again. Tap Back.".into(),
            (11, _) => "Push both sticks at once, in different directions, and hold them. Tap Done while holding (or just after).".into(),
            (12, _) => "Did the screen stay on through step 9?".into(),
            (13, 0) => "Go to the home screen, wait 5 seconds, then open this app again.".into(),
            (13, _) => "Back: reconnecting…".into(),
            (14, 0) => "On the Mac, open today's LocalGPT: Phone, then Turn on (or Pair a device), then click the address under the code. Then tap Paste link here.".into(),
            (14, _) => "Talking to LocalGPT…".into(),
            (15, 0) => "Swipe this app away in the app switcher, then open it again.".into(),
            (15, _) => "Reconnecting with the keys read back from the Keychain…".into(),
            _ => String::new(),
        }
    }

    fn step_controls(&mut self, ui: &mut Ui) {
        let big = |t: &str| RichText::new(t).size(22.0);
        match (self.progress.step, self.sub) {
            (2..=8, _) | (11, _) => {
                if ui.button(big("Done")).clicked() {
                    self.done();
                }
            }
            (9, 0) => {
                if ui.button(big("Start")).clicked() {
                    self.done();
                }
            }
            (10, s) => {
                if ui
                    .button(big(if s % 2 == 0 { "Aimed" } else { "Back" }))
                    .clicked()
                {
                    self.done();
                }
            }
            (12, _) => {
                ui.horizontal(|ui| {
                    if ui.button(big("Yes")).clicked() {
                        self.act("yes");
                    }
                    if ui.button(big("No")).clicked() {
                        self.act("no");
                    }
                });
            }
            (14, 0) => {
                if ui.button(big("Paste link")).clicked() {
                    self.paste();
                }
                if ui.button("Use the typed link").clicked() {
                    let text = self.link_text.clone();
                    self.handle_link(&text);
                }
            }
            _ => {}
        }
    }

    /// Two sticks from raw touches: each finger owns the stick it landed on.
    fn sticks_ui(&mut self, ui: &mut Ui) {
        let size = 130.0;
        let (left_rect, right_rect) = ui
            .horizontal(|ui| {
                let (l, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
                ui.add_space(30.0);
                let (r, _) =
                    ui.allocate_exact_size(egui::vec2(size * 0.5, size), egui::Sense::hover());
                (l, r)
            })
            .inner;
        let events = ui.input(|i| i.events.clone());
        let mut touched = false;
        for event in &events {
            if let egui::Event::Touch { id, phase, pos, .. } = event {
                touched = true;
                let id = id.0;
                match phase {
                    egui::TouchPhase::Start => {
                        if left_rect.contains(*pos) && self.sticks.left_touch.is_none() {
                            self.sticks.left_touch = Some(id);
                        } else if right_rect.contains(*pos) && self.sticks.right_touch.is_none() {
                            self.sticks.right_touch = Some(id);
                        }
                    }
                    egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                        if self.sticks.left_touch == Some(id) {
                            self.sticks.left_touch = None;
                            self.sticks.left = [0.0, 0.0];
                        }
                        if self.sticks.right_touch == Some(id) {
                            self.sticks.right_touch = None;
                            self.sticks.right = 0.0;
                        }
                        continue;
                    }
                    egui::TouchPhase::Move => {}
                }
                if self.sticks.left_touch == Some(id) {
                    let d = (*pos - left_rect.center()) / (size / 2.0);
                    self.sticks.left = [d.x.clamp(-1.0, 1.0), d.y.clamp(-1.0, 1.0)];
                }
                if self.sticks.right_touch == Some(id) {
                    self.sticks.right =
                        ((pos.y - right_rect.center().y) / (size / 2.0)).clamp(-1.0, 1.0);
                }
            }
        }
        // A mouse (the simulator's pointer) works one stick at a time.
        if !touched && self.sticks.left_touch.is_none() && self.sticks.right_touch.is_none() {
            let (down, pos) = ui.input(|i| (i.pointer.primary_down(), i.pointer.interact_pos()));
            match (down, pos) {
                (true, Some(p)) => {
                    let on = *self.sticks.pointer_on.get_or_insert(left_rect.contains(p));
                    if on {
                        let d = (p - left_rect.center()) / (size / 2.0);
                        self.sticks.left = [d.x.clamp(-1.0, 1.0), d.y.clamp(-1.0, 1.0)];
                    } else if right_rect.contains(p) || self.sticks.pointer_on == Some(false) {
                        self.sticks.right =
                            ((p.y - right_rect.center().y) / (size / 2.0)).clamp(-1.0, 1.0);
                    }
                }
                _ => {
                    if self.sticks.pointer_on.take().is_some() {
                        self.sticks.left = [0.0, 0.0];
                        self.sticks.right = 0.0;
                    }
                }
            }
        }
        let painter = ui.painter();
        let stroke = egui::Stroke::new(2.0, Color32::GRAY);
        painter.circle_stroke(left_rect.center(), size / 2.0, stroke);
        painter.rect_stroke(right_rect, 12.0, stroke, egui::StrokeKind::Inside);
        let knob = left_rect.center()
            + egui::vec2(self.sticks.left[0], self.sticks.left[1]) * (size / 2.0);
        painter.circle_filled(knob, 18.0, Color32::LIGHT_BLUE);
        let knob = right_rect.center() + egui::vec2(0.0, self.sticks.right) * (size / 2.0);
        painter.circle_filled(knob, 18.0, Color32::LIGHT_BLUE);
        let live = self.shared.lock().expect("shared").sticks;
        ui.label(
            RichText::new(format!(
                "truck {:.2}  pedestal {:.2}  dolly {:.2}",
                live[0], live[1], live[2]
            ))
            .small(),
        );
        if self.sticks.left_touch.is_some()
            || self.sticks.right_touch.is_some()
            || self.sticks.pointer_on.is_some()
        {
            ui.ctx().request_repaint();
        }
    }
}

fn parse_drive(text: &str) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = text
        .split(';')
        .filter_map(|part| {
            let (at, action) = part.split_once(':')?;
            Some((at.trim().parse().ok()?, action.trim().to_string()))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Memory;

    #[test]
    fn the_drive_script_reads_in_time_order() {
        assert_eq!(
            parse_drive("6:pair; 4:link=http://x:1/#a=b ;bad;9:done"),
            vec![
                (4.0, "link=http://x:1/#a=b".into()),
                (6.0, "pair".into()),
                (9.0, "done".into())
            ]
        );
    }

    #[test]
    fn a_fresh_app_asks_for_a_link_and_keeps_no_secret_in_its_file() {
        let mut app = CheckApp::new(Memory::default());
        assert!(matches!(app.screen, Screen::Pair));
        // The no-sensor message, not a crash.
        assert_eq!(
            app.motion_error.as_deref(),
            Some("This device has no motion sensor.")
        );
        app.link_text = "not a link".into();
        app.act("use");
        assert!(app.error.as_deref().unwrap().starts_with("That isn't"));
        let link = format!(
            "http://192.168.1.20:9890/#camera={}&key={}",
            "ab".repeat(16),
            "cd".repeat(32)
        );
        app.link_text = link.clone();
        app.act("use");
        assert!(matches!(app.screen, Screen::Confirm(_)));
        app.act("pair");
        assert!(matches!(app.screen, Screen::Check));
        let file = app.platform.file.clone().unwrap();
        assert!(
            !file.contains(&"ab".repeat(16)),
            "the code reached the file"
        );
        assert_eq!(app.platform.secrets.len(), 1);
        let private = app.platform.secrets.values().next().unwrap();
        assert!(
            !file.contains(&hex(private)),
            "the private key reached the file"
        );
        app.act("forget");
        assert!(app.platform.secrets.is_empty());
        assert!(matches!(app.screen, Screen::Pair));
    }
}
