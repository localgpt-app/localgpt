//! The check app on iOS: eframe's window (full screen, the adapter's own
//! limits, design 2.4) and the operating system's interfaces through
//! `objc2` and `security-framework`: CoreMotion with design 2.5's frame
//! fallback, the idle timer, the pasteboard, the model, the two life-cycle
//! notifications, and the Keychain.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use eframe::egui;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, msg_send, sel};
use objc2_core_motion::{CMAttitudeReferenceFrame, CMDeviceMotion, CMMotionManager};
use objc2_foundation::{NSError, NSNotification, NSNotificationCenter, NSOperationQueue};
use objc2_ui_kit::{
    UIApplication, UIApplicationDidBecomeActiveNotification,
    UIApplicationWillResignActiveNotification, UIDevice, UIPasteboard,
};
use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::passwords::{
    delete_generic_password_options, generic_password, set_generic_password_options,
};
use security_framework::passwords_options::PasswordOptions;

use spike_phone_check::platform::{DeviceFacts, Frame, Lifecycle, Platform};
use spike_phone_check::ui::CheckApp;
use spike_phone_check::wire::Reading;

/// The Keychain's service: the check app's bundle id.
const SERVICE: &str = "app.localgpt.spike.phone-check";
/// Made-up samples on a device without a sensor (the simulator), when set.
const SYNTHETIC: &str = "PHONE_CHECK_SYNTHETIC";

/// eframe, winit and wgpu report through `log`: info and above to stderr,
/// which `--console` shows.
struct Stderr;
impl log::Log for Stderr {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Info && !m.target().starts_with("naga")
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("[{} {}] {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}
static LOGGER: Stderr = Stderr;
static GPU_INTER_STAGE: AtomicU32 = AtomicU32::new(0);

pub fn run() {
    let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(log::LevelFilter::Info));
    eprintln!("phone-check: starting");
    let mut options = eframe::NativeOptions {
        // Without it winit's window is 1280×720 points in a corner.
        viewport: egui::ViewportBuilder::default().with_fullscreen(true),
        ..Default::default()
    };
    // egui-wgpu asks for wgpu's default limits (16 inter-stage variables);
    // the simulator's GPU allows 15. The adapter's own limits, recorded.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.device_descriptor = Arc::new(|adapter| {
            let limits = adapter.limits();
            GPU_INTER_STAGE.store(limits.max_inter_stage_shader_variables, Ordering::Relaxed);
            eframe::wgpu::DeviceDescriptor {
                label: Some("phone-check"),
                required_limits: limits,
                ..Default::default()
            }
        });
    }
    let result = eframe::run_native(
        "LocalGPT Camera check",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_zoom_factor(1.4);
            Ok(Box::new(Window {
                app: CheckApp::new(Ios::new()),
                frames: 0,
            }))
        }),
    );
    eprintln!("phone-check: run_native returned {result:?}");
}

struct Window {
    app: CheckApp<Ios>,
    frames: u64,
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frames += 1;
        let first = self.frames == 1;
        if first {
            let limit = GPU_INTER_STAGE.load(Ordering::Relaxed);
            if limit > 0 {
                self.app.set_gpu_limit(limit);
            }
            let rect = ui.ctx().content_rect();
            eprintln!(
                "phone-check: first frame, {:.0}×{:.0} points",
                rect.width(),
                rect.height()
            );
        }
        self.app.tick(first);
        egui::CentralPanel::default().show(ui, |ui| self.app.ui(ui));
        // The live readout and the timers move without a touch.
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.app.drive_input(raw_input);
    }
}

pub struct Ios {
    manager: Retained<CMMotionManager>,
    queue: Retained<NSOperationQueue>,
    events: Arc<Mutex<Vec<Lifecycle>>>,
    _observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    synthetic_stop: Option<Arc<AtomicBool>>,
}

impl Ios {
    fn new() -> Self {
        let events: Arc<Mutex<Vec<Lifecycle>>> = Default::default();
        let center = NSNotificationCenter::defaultCenter();
        let mut observers = Vec::new();
        for (name, event) in [
            (
                unsafe { UIApplicationWillResignActiveNotification },
                Lifecycle::WillResignActive,
            ),
            (
                unsafe { UIApplicationDidBecomeActiveNotification },
                Lifecycle::DidBecomeActive,
            ),
        ] {
            let events = Arc::clone(&events);
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
                if let Ok(mut e) = events.lock() {
                    e.push(event);
                }
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            observers.push(token);
        }
        Self {
            manager: unsafe { CMMotionManager::new() },
            queue: NSOperationQueue::new(),
            events,
            _observers: observers,
            synthetic_stop: None,
        }
    }

    fn options(account: &str) -> PasswordOptions {
        PasswordOptions::new_generic_password(SERVICE, account)
    }
}

fn reference(frame: Frame) -> CMAttitudeReferenceFrame {
    match frame {
        Frame::Corrected => CMAttitudeReferenceFrame::XArbitraryCorrectedZVertical,
        Frame::Plain => CMAttitudeReferenceFrame::XArbitraryZVertical,
    }
}

impl Platform for Ios {
    fn paste(&mut self) -> Option<String> {
        let board = UIPasteboard::generalPasteboard();
        unsafe { board.string() }.map(|s| s.to_string())
    }

    fn secret(&mut self, account: &str) -> Result<Option<Vec<u8>>, String> {
        match generic_password(Self::options(account)) {
            Ok(bytes) => Ok(Some(bytes)),
            // errSecItemNotFound
            Err(e) if e.code() == -25300 => Ok(None),
            Err(e) => Err(format!("{e} ({})", e.code())),
        }
    }

    fn set_secret(&mut self, account: &str, secret: &[u8]) -> Result<(), String> {
        let _ = delete_generic_password_options(Self::options(account));
        let mut options = Self::options(account);
        // This device only, while unlocked: never synced or restored
        // elsewhere (design 3.4).
        let access = SecAccessControl::create_with_protection(
            Some(ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly),
            0,
        )
        .map_err(|e| format!("{e} ({})", e.code()))?;
        options.set_access_control(access);
        set_generic_password_options(secret, options).map_err(|e| format!("{e} ({})", e.code()))
    }

    fn delete_secret(&mut self, account: &str) {
        let _ = delete_generic_password_options(Self::options(account));
    }

    fn load(&mut self) -> Option<String> {
        std::fs::read_to_string(state_file()?).ok()
    }

    fn save(&mut self, text: &str) {
        let Some(path) = state_file() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("phone-check: couldn't save its file: {e}");
        }
    }

    fn keep_awake(&mut self, on: bool) {
        if let Some(mtm) = MainThreadMarker::new() {
            UIApplication::sharedApplication(mtm).setIdleTimerDisabled(on);
        }
    }

    fn facts(&self) -> DeviceFacts {
        let (model, os) = match MainThreadMarker::new() {
            Some(mtm) => {
                let d = UIDevice::currentDevice(mtm);
                (
                    d.model().to_string(),
                    format!("{} {}", d.systemName(), d.systemVersion()),
                )
            }
            None => (String::new(), String::new()),
        };
        // New in the iOS 27.2 SDK, not in objc2-core-motion 0.3.2.
        let class = CMMotionManager::class();
        let has: bool = unsafe { msg_send![class, respondsToSelector: sel!(authorizationStatus)] };
        let motion_authorization = if has {
            let status: isize = unsafe { msg_send![class, authorizationStatus] };
            match status {
                0 => "not determined".into(),
                1 => "restricted".into(),
                2 => "denied".into(),
                3 => "authorized".into(),
                n => format!("{n}"),
            }
        } else {
            "absent".into()
        };
        let available = unsafe { CMMotionManager::availableAttitudeReferenceFrames() };
        let mut frames = Vec::new();
        for frame in [Frame::Corrected, Frame::Plain] {
            if available.contains(reference(frame)) {
                frames.push(frame);
            }
        }
        let has_motion = unsafe { self.manager.isDeviceMotionAvailable() };
        DeviceFacts {
            model,
            os,
            motion_authorization,
            has_motion,
            frames,
            synthetic: !has_motion && std::env::var_os(SYNTHETIC).is_some(),
        }
    }

    fn start_motion(&mut self, frame: Frame, to: Sender<Reading>) -> Result<Frame, String> {
        let facts = self.facts();
        if !facts.has_motion {
            if facts.synthetic {
                let stop = Arc::new(AtomicBool::new(false));
                self.synthetic_stop = Some(Arc::clone(&stop));
                std::thread::spawn(move || synthetic(to, stop));
                return Ok(Frame::Plain);
            }
            return Err("This device has no motion sensor.".into());
        }
        // Design 2.5: the corrected frame when offered, else the plain one.
        let frame = if facts.frames.contains(&frame) {
            frame
        } else if facts.frames.contains(&Frame::Plain) {
            Frame::Plain
        } else {
            frame
        };
        unsafe { self.manager.setDeviceMotionUpdateInterval(0.01) };
        let handler = RcBlock::new(move |motion: *mut CMDeviceMotion, _error: *mut NSError| {
            let Some(motion) = (unsafe { motion.as_ref() }) else {
                return;
            };
            let q = unsafe { motion.attitude().quaternion() };
            let g = unsafe { motion.gravity() };
            let _ = to.send(Reading {
                q: [q.x, q.y, q.z, q.w],
                gravity: [g.x, g.y, g.z],
                t: unsafe { motion.timestamp() },
            });
        });
        unsafe {
            self.manager
                .startDeviceMotionUpdatesUsingReferenceFrame_toQueue_withHandler(
                    reference(frame),
                    &self.queue,
                    RcBlock::as_ptr(&handler),
                )
        };
        Ok(frame)
    }

    fn stop_motion(&mut self) {
        unsafe { self.manager.stopDeviceMotionUpdates() };
        if let Some(stop) = self.synthetic_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn lifecycle(&mut self) -> Vec<Lifecycle> {
        self.events
            .lock()
            .map(|mut e| std::mem::take(&mut *e))
            .unwrap_or_default()
    }
}

/// `Library/Application Support/phone-check.json` in the app's container.
fn state_file() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::PathBuf::from(home).join("Library/Application Support/phone-check.json"))
}

/// 100 made-up readings a second: landscape (+x up), level, panning slowly,
/// so the listener's decomposition can be watched on a simulator. Never on
/// a phone with a sensor.
fn synthetic(to: Sender<Reading>, stop: Arc<AtomicBool>) {
    let started = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let t = started.elapsed().as_secs_f64();
        // R = Rz(pan) · Ry(−90): +x up, camera level.
        let pan = (10.0 * t).to_radians();
        let qz = [0.0, 0.0, (pan / 2.0).sin(), (pan / 2.0).cos()];
        let h = (-90f64).to_radians() / 2.0;
        let qy = [0.0, h.sin(), 0.0, h.cos()];
        let q = mul(qz, qy);
        let reading = Reading {
            q,
            gravity: [-1.0, 0.0, 0.0],
            t: 1000.0 + t,
        };
        if to.send(reading).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
