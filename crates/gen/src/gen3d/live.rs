//! `--live <dir>`: Gen as the canvas of a live `.world` folder — a proof of
//! concept (branch `poc/live-editing`).
//!
//! The window shows the world and nothing in it talks to a model. Agents
//! work from their own terminal: they write asset files into the folder and
//! send batches of ops to a small HTTP API served here on localhost and
//! advertised in `.live/endpoint.json`. `LiveWorld` (world-agent) checks and
//! commits each batch — whole or not at all — and the canvas applies what
//! was committed. The same API takes screenshots, reports what the person
//! has selected, undoes, and replays the world's git history commit by
//! commit. The folder's `AGENTS.md` tells an agent all of this.
//!
//! The history is non-linear. The canvas can show any point in it (the
//! app's history panel, `POST /goto`), and a batch that names an earlier
//! entry (`"at"`) starts a branch there while the head — `manifest.json`,
//! main's tip — stays where it was. The canvas follows a commit when it
//! continues what is on screen and otherwise only grows the history, so an
//! agent working on main never yanks a person off the point they chose.

use std::collections::{HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use bevy::camera::{ImageRenderTarget, NormalizedRenderTarget};
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::mouse::MouseButtonInput;
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::window::{CursorMoved, PrimaryWindow, WindowEvent};
use localgpt_world_agent::generate::{self, Generator as _, Run, SEED_WORLD};
/// What the window and `POST /bookmark` ask of the authority.
pub use localgpt_world_agent::headless::BookmarkChange;
use localgpt_world_agent::lint;
use localgpt_world_agent::live::{self, LiveWorld};
use localgpt_world_agent::presentation::{self, Sampler};
use localgpt_world_types as wt;
use serde_json::{Value, json};

use super::canvas_edit::{Named, Patched, PersonIntent, PersonPreview};
use super::ops_apply::OpsApplier;
use super::plugin::FlyCam;
use super::registry::GenEntity;
use crate::inspector::InspectorSelection;

/// A request the API thread hands to the app, answered over `reply`.
struct Call {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
    reply: Sender<Reply>,
}

struct Reply {
    status: u16,
    body: Value,
    /// The board pages are HTML; everything else is JSON.
    content_type: &'static str,
    /// A file the answer names; the API thread waits for it to be written.
    wait_for: Option<PathBuf>,
}

impl Reply {
    fn ok(body: Value) -> Self {
        Self {
            status: 200,
            body,
            content_type: "application/json",
            wait_for: None,
        }
    }

    fn status(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            content_type: "application/json",
            wait_for: None,
        }
    }

    /// A rendered page (`GET /board`): sent as it is, not JSON-quoted.
    fn html(body: String) -> Self {
        Self {
            status: 200,
            body: Value::String(body),
            content_type: "text/html; charset=utf-8",
            wait_for: None,
        }
    }
}

/// The API's own address, so a panel can open board pages in the
/// person's browser (the token rides the query, which the API accepts for
/// `GET /board` alone — it already sits in `.live/endpoint.json`).
#[derive(Resource, Clone)]
pub struct LiveEndpoint {
    pub url: String,
    pub token: String,
}

/// A screenshot of a moment (`GET /screenshot?time_s=…&camera=…`): the world
/// sampled then, rendered offscreen through the camera asked for, or from
/// where the person's camera stands. Nothing of it is written: the scene is
/// posed at that moment for the frames the offscreen camera renders, and the
/// clock's poses are back the frame after ([`capture_sampled_shots`]).
struct SampledShot {
    path: PathBuf,
    /// The document on screen, at `time_s`.
    sampler: Sampler,
    time_s: f64,
    view: Transform,
    projection: Projection,
    size: UVec2,
    /// The offscreen camera and its image, once made.
    camera: Option<(Entity, Handle<Image>)>,
    /// The entities posed for it, to hand back to the clock.
    posed: Vec<Entity>,
    /// Frames the camera renders before the picture is taken.
    frames_left: u8,
}

/// The open live world and the canvas's own bookkeeping.
#[derive(Resource)]
pub(crate) struct Live {
    world: LiveWorld,
    /// The non-linear view over the same log: seeks, tips, and the delta
    /// between what the canvas shows and where it is going. The authority
    /// commits; this follows — one document, two halves of the reconciler.
    view: localgpt_world_editor::Editor,
    calls: Mutex<Receiver<Call>>,
    started: bool,
    guard: Timer,
    /// Counts down to a fresh `.live/preview.png` after a change.
    preview: Option<Timer>,
    /// Screenshots to take this frame.
    shots: Vec<PathBuf>,
    /// Screenshots of a moment, taken one after another.
    sampled_shots: VecDeque<SampledShot>,
    shot_count: u32,
    /// Calls the second system answers (camera, selection, screenshots).
    deferred: Vec<Call>,
    camera: Option<wt::CameraDef>,
    replay: Option<Replay>,
    /// Set whenever the history or the canvas's place in it changes, so the
    /// rail's snapshot is rebuilt once rather than every frame.
    history_dirty: bool,
    /// The answer to the window's newest bookmark ask ([`LiveHistory`]).
    bookmark_answer: BookmarkAnswer,
    /// Set whenever the scene applied ops, so the shot thumbnails re-render
    /// even when the shot list itself is unchanged (a prop moved inside a
    /// frame). Flushed to [`super::shots::ThumbsDirty`] each frame.
    thumbs_dirty: bool,
    /// Set whenever the canvas wrote the scene, or showed the presentation
    /// another document, after the clock posed the frame: [`pose_again`]
    /// poses it once more before it is drawn.
    pose_dirty: bool,
    /// The newest thing that happened, for the history: a commit, or a refusal.
    status: Option<String>,
    /// Agents' batches show on the canvas before they commit, and the
    /// person accepts or rejects each one (`LOCALGPT_REVIEW=1` starts on).
    pub(crate) review: bool,
    /// The batch on the canvas awaiting the person's decision.
    proposal: Option<Proposal>,
    /// A panel's held edit (a drag on a field), shown ahead of the document
    /// until the commit it lets go as, a seek, a proposal or a replay.
    held: Vec<Patched>,
    /// Every proposal so far, for `GET /proposals`.
    proposals: Vec<ProposalRecord>,
    /// A person's input, synthesized — the queue `POST /input` fills, one
    /// event emitted per frame. `None` unless the app started with
    /// `LOCALGPT_SYNTHETIC_INPUT=1`: it is a test's seam, and with it an
    /// agent could press Enter on its own proposal.
    synthetic: Option<VecDeque<SyntheticEvent>>,
}

impl Live {
    /// The open package's folder.
    pub(crate) fn package_dir(&self) -> &Path {
        self.world.dir()
    }

    /// The entry the canvas shows (`None`: the base), and how many the
    /// history holds: what changes when either does.
    pub(super) fn entry_on_screen(&self) -> (Option<String>, usize) {
        (
            self.view.tip().map(str::to_string),
            self.world.entries().len(),
        )
    }

    /// The seed world that stands where the canvas is: its run.
    pub(super) fn seed_run(&self) -> Option<Run> {
        let runs = self.world.runs_at(self.view.tip()?).ok()?;
        runs.into_iter()
            .rev()
            .find(|run| run.generator == SEED_WORLD.name())
    }

    /// Every seed world the history holds, oldest first: its entry, and its
    /// run. One undone since is there too: its entry shows it.
    pub(super) fn seed_runs(&self) -> Vec<(&localgpt_world_sync::OpLogEntry, Run)> {
        let entries = self.world.entries().iter();
        entries
            .filter_map(|entry| Some((entry, Run::of(entry)?)))
            .filter(|(_, run)| run.generator == SEED_WORLD.name())
            .collect()
    }

    /// What an entity is called in the document on screen.
    pub(super) fn name_of(&self, id: u64) -> Option<String> {
        self.view
            .doc()
            .get(id)
            .map(|entity| entity.name.as_str().to_string())
    }

    /// The light and the haze of the document on screen.
    pub(super) fn environment(&self) -> Option<wt::EnvironmentDef> {
        self.view.doc().environment.clone()
    }
}

/// A person's input, synthesized for a test that drives the canvas with
/// no one at the keyboard. One event lands per frame, so a press and a
/// release fall on different frames as a hand's do.
#[derive(Debug, Clone)]
enum SyntheticEvent {
    /// The pointer, in window points.
    Cursor(Vec2),
    Button {
        button: MouseButton,
        pressed: bool,
    },
    Key {
        key: KeyCode,
        pressed: bool,
    },
}

fn parse_synthetic(value: &Value) -> Result<SyntheticEvent, String> {
    if let Some(at) = value.get("cursor") {
        let xy: [f32; 2] = serde_json::from_value(at.clone())
            .map_err(|_| "\"cursor\" is [x, y] in window points".to_string())?;
        return Ok(SyntheticEvent::Cursor(Vec2::new(xy[0], xy[1])));
    }
    let pressed = value
        .get("pressed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Some(button) = value.get("button").and_then(Value::as_str) {
        let button = match button {
            "left" => MouseButton::Left,
            "right" => MouseButton::Right,
            "middle" => MouseButton::Middle,
            other => return Err(format!("no mouse button '{other}'")),
        };
        return Ok(SyntheticEvent::Button { button, pressed });
    }
    if let Some(key) = value.get("key").and_then(Value::as_str) {
        let key = key_code(key).ok_or_else(|| format!("no key '{key}'"))?;
        return Ok(SyntheticEvent::Key { key, pressed });
    }
    Err("an event is {\"cursor\": [x, y]}, {\"button\": \"left\", \"pressed\": true} or {\"key\": \"Enter\", \"pressed\": true}".into())
}

/// The keys the canvas answers to, by their `KeyCode` names.
fn key_code(name: &str) -> Option<KeyCode> {
    Some(match name {
        "Enter" => KeyCode::Enter,
        "Escape" => KeyCode::Escape,
        "Delete" => KeyCode::Delete,
        "Backspace" => KeyCode::Backspace,
        "ArrowUp" => KeyCode::ArrowUp,
        "ArrowDown" => KeyCode::ArrowDown,
        "ArrowLeft" => KeyCode::ArrowLeft,
        "ArrowRight" => KeyCode::ArrowRight,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Comma" => KeyCode::Comma,
        "Period" => KeyCode::Period,
        "Minus" => KeyCode::Minus,
        "Equal" => KeyCode::Equal,
        "KeyD" => KeyCode::KeyD,
        "KeyG" => KeyCode::KeyG,
        "KeyH" => KeyCode::KeyH,
        "KeyY" => KeyCode::KeyY,
        "KeyZ" => KeyCode::KeyZ,
        "KeyL" => KeyCode::KeyL,
        "Tab" => KeyCode::Tab,
        // The camera's keys, to look from somewhere else.
        "KeyW" => KeyCode::KeyW,
        "KeyA" => KeyCode::KeyA,
        "KeyS" => KeyCode::KeyS,
        "KeyQ" => KeyCode::KeyQ,
        "Space" => KeyCode::Space,
        "ShiftLeft" => KeyCode::ShiftLeft,
        "ControlLeft" => KeyCode::ControlLeft,
        "SuperLeft" => KeyCode::SuperLeft,
        "AltLeft" => KeyCode::AltLeft,
        "F1" => KeyCode::F1,
        _ => return None,
    })
}

/// Emit the next synthesized event as the input it stands for: the same
/// messages the window would send, so picking, the handles and the keys
/// all see a hand.
#[allow(clippy::too_many_arguments)] // a Bevy system; the repo's convention
fn inject_synthetic_input(
    mut live: ResMut<Live>,
    windows: Query<Entity, With<PrimaryWindow>>,
    offscreen: Option<Res<super::offscreen::OffscreenRenderTarget>>,
    mut keys: MessageWriter<KeyboardInput>,
    mut buttons: MessageWriter<MouseButtonInput>,
    mut cursor: MessageWriter<CursorMoved>,
    mut motions: MessageWriter<bevy::input::mouse::MouseMotion>,
    mut window_events: MessageWriter<WindowEvent>,
    mut pointer_inputs: MessageWriter<PointerInput>,
    mut cursor_last: Local<Vec2>,
) {
    let Some(event) = live.synthetic.as_mut().and_then(VecDeque::pop_front) else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let state = |pressed: bool| {
        if pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        }
    };
    // The window backend sends each input twice: as its own message, and
    // wrapped in `WindowEvent` — picking reads the wrapper, the button maps
    // read the message. Both, then, as a real hand gets.
    //
    // With the canvas rendering into an image (`LOCALGPT_OFFSCREEN_SHOTS`),
    // picking would pair a window pointer with no camera: the pointer is
    // fed to picking directly, aimed at the image, instead of the wrapper.
    let image_target = offscreen
        .as_ref()
        .and_then(|o| o.image_handle.clone())
        .map(|handle| {
            NormalizedRenderTarget::Image(ImageRenderTarget {
                handle,
                scale_factor: 1.0,
            })
        });
    match event {
        SyntheticEvent::Cursor(position) => {
            let delta = position - *cursor_last;
            let moved = CursorMoved {
                window,
                position,
                delta: None,
            };
            cursor.write(moved.clone());
            // The raw motion the camera's look reads, as the device sends it.
            motions.write(bevy::input::mouse::MouseMotion { delta });
            match &image_target {
                Some(target) => {
                    pointer_inputs.write(PointerInput {
                        pointer_id: PointerId::Mouse,
                        location: Location {
                            target: target.clone(),
                            position,
                        },
                        action: PointerAction::Move { delta },
                    });
                }
                None => {
                    window_events.write(WindowEvent::CursorMoved(moved));
                }
            }
            *cursor_last = position;
        }
        SyntheticEvent::Button { button, pressed } => {
            let input = MouseButtonInput {
                button,
                state: state(pressed),
                window,
            };
            buttons.write(input);
            match &image_target {
                Some(target) => {
                    let pointer_button = match button {
                        MouseButton::Right => PointerButton::Secondary,
                        MouseButton::Middle => PointerButton::Middle,
                        _ => PointerButton::Primary,
                    };
                    pointer_inputs.write(PointerInput {
                        pointer_id: PointerId::Mouse,
                        location: Location {
                            target: target.clone(),
                            position: *cursor_last,
                        },
                        action: if pressed {
                            PointerAction::Press(pointer_button)
                        } else {
                            PointerAction::Release(pointer_button)
                        },
                    });
                }
                None => {
                    window_events.write(WindowEvent::MouseButtonInput(input));
                }
            }
        }
        SyntheticEvent::Key { key, pressed } => {
            let input = KeyboardInput {
                key_code: key,
                logical_key: Key::Unidentified(NativeKey::Unidentified),
                state: state(pressed),
                text: None,
                repeat: false,
                window,
            };
            keys.write(input.clone());
            window_events.write(WindowEvent::KeyboardInput(input));
        }
    }
}

/// `LOCALGPT_OFFSCREEN_SHOTS=1`: the canvas renders into an image rather
/// than the window, and `GET /screenshot` reads that image. For a test on
/// a locked or sleeping screen, where a window's surface stays black
/// whatever the scene does; the window itself goes dark meanwhile.
fn offscreen_canvas(
    mut commands: Commands,
    mut offscreen: ResMut<super::offscreen::OffscreenRenderTarget>,
    mut cameras: Query<(Entity, &mut bevy::camera::RenderTarget), With<FlyCam>>,
    mut images: ResMut<Assets<Image>>,
) {
    for (camera, mut target) in &mut cameras {
        if matches!(*target, bevy::camera::RenderTarget::Window(_)) {
            *target = offscreen.target(&mut images);
            // `bevy_ui` draws through the camera that targets the primary
            // window; with none, the world's HUD and the selection box would
            // be laid out against nothing and drawn nowhere. This camera is
            // it now.
            commands.entity(camera).insert(bevy::ui::IsDefaultUiCamera);
        }
    }
}

/// The handles' places in the window, for a driver with no eyes: the
/// origin, the three arrow ends, a point on each ring (near where it faces
/// the camera, a turn along it away from the arrows it crosses) and the
/// scale cube.
fn handle_points(
    handles: Option<&super::canvas_edit::Handles>,
    cameras: &Query<(&Camera, &GlobalTransform), With<FlyCam>>,
) -> Value {
    let (Some(frame), Ok((camera, global))) = (handles.and_then(|h| h.frame()), cameras.single())
    else {
        return Value::Null;
    };
    let at = |world: Vec3| {
        camera
            .world_to_viewport(global, world)
            .ok()
            .map(|v| json!([v.x, v.y]))
            .unwrap_or(Value::Null)
    };
    let to_camera = global.translation() - frame.origin;
    // A point of each ring near the camera: in the ring's plane, toward the
    // camera, then an eighth of a turn along the ring so it is not where an
    // arrow crosses it (the arrows win a tie there).
    let axes = frame.axes;
    let on_ring = |i: usize| {
        let axis = axes[i];
        let facing = (to_camera - axis * to_camera.dot(axis)).normalize_or(axes[(i + 1) % 3]);
        let spoke = Quat::from_axis_angle(axis, std::f32::consts::FRAC_PI_4) * facing;
        at(frame.origin + spoke * frame.ring_radius)
    };
    json!({
        "origin": at(frame.origin),
        "x": at(frame.origin + axes[0] * frame.length),
        "y": at(frame.origin + axes[1] * frame.length),
        "z": at(frame.origin + axes[2] * frame.length),
        "ring_x": on_ring(0),
        "ring_y": on_ring(1),
        "ring_z": on_ring(2),
        // The ring about the vertical, under the name it had alone.
        "ring": on_ring(1),
        "scale": at(frame.scale_at),
        // Along the entity's own axes (`L`), or the world's.
        "local": frame.local,
        // The one under the pointer now, if any.
        "hot": handles.and_then(|h| h.hot_name()),
    })
}

/// An agent's batch shown on the canvas before it commits — the person
/// accepts it (it goes through the authority then, as it would have) or
/// rejects it (the canvas is put back from the document). What DeepMonkey
/// calls a previewable, cancelable AI edit; here it is a batch read
/// against the world on screen without being written.
pub(crate) struct Proposal {
    pub(crate) n: u64,
    pub(crate) author: String,
    /// The entry it builds on: what the canvas showed when it arrived.
    at: Option<String>,
    batch: Value,
    /// The world the canvas shows while it is pending.
    shown: wt::WorldManifest,
    pub(crate) changes: Vec<String>,
}

struct ProposalRecord {
    n: u64,
    author: String,
    changes: Vec<String>,
    /// What the authority warned about the batch (a delete that leaves a
    /// behavior without its target), for whoever shows the proposal.
    warnings: Vec<String>,
    outcome: Outcome,
}

enum Outcome {
    Pending,
    Accepted { revision: u64 },
    Rejected { why: String },
}

impl ProposalRecord {
    fn to_json(&self) -> Value {
        let (status, revision, why) = match &self.outcome {
            Outcome::Pending => ("pending", None, None),
            Outcome::Accepted { revision } => ("accepted", Some(*revision), None),
            Outcome::Rejected { why } => ("rejected", None, Some(why.clone())),
        };
        json!({
            "proposal": self.n,
            "author": self.author,
            "changes": self.changes,
            "warnings": self.warnings,
            "status": status,
            "revision": revision,
            "why": why,
        })
    }
}

/// The person's decision on the proposal on the canvas.
#[derive(Message, Debug, Clone)]
pub struct ReviewDecision(pub bool);

/// What a panel draws of the proposal on the canvas, published when one
/// arrives and when it is decided: who proposes, what changes, and the
/// shot list as it would be — what the timeline draws dashed.
#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct LiveReview {
    pub pending: Option<PendingReview>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingReview {
    pub n: u64,
    pub author: String,
    pub changes: Vec<String>,
    /// The entities on screen it would change or delete, by id.
    pub entities: Vec<u64>,
    /// The proposal's world's shots, in `shot.order`.
    pub shots: Vec<localgpt_previs::ShotRow>,
}

/// What a history panel draws: the log as rows, and where the canvas is.
///
/// Published by `live_world` whenever the history or the canvas's place in it
/// changes, so a panel draws from a snapshot and never reaches into the
/// authority or the view. Rows are in file order.
#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct LiveHistory {
    pub rows: Vec<HistoryRow>,
    /// The entry the canvas shows, or `None` for the base.
    pub current: Option<String>,
    /// The newest commit or refusal, in one line.
    pub status: Option<String>,
    /// The canvas's answer to the window's newest bookmark ask, apart
    /// from `status`, which anything on the canvas overwrites: the panel's
    /// name field reads its own answer here.
    pub bookmark_answer: BookmarkAnswer,
}

/// The canvas's answer to a bookmark ask from the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BookmarkAnswer {
    /// How many of the window's bookmark asks have been answered, this one
    /// included: it moves once per ask, so two refusals in the same words
    /// are two answers.
    pub n: u64,
    /// Why it was refused; `None` when it took.
    pub refused: Option<String>,
}

/// One entry of the log, as the history panel shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryRow {
    pub id: String,
    /// The entry it builds on; `None` for one built on the base.
    pub parent: Option<String>,
    pub revision: u64,
    pub author: String,
    pub summary: String,
    /// The entry's own message, when the author gave one.
    pub message: Option<String>,
    /// When it was written (milliseconds since the epoch).
    pub timestamp_ms: u64,
    /// Nothing builds on this entry: the end of a branch.
    pub tip: bool,
    /// Main's tip — the entry whose world `manifest.json` holds.
    pub head: bool,
    /// How many entities the world holds at this entry: the number
    /// `localgpt world show --at <id>` prints first. `None` where the
    /// entry's fold stops, which can happen only off main's path.
    pub entities: Option<usize>,
    /// The bookmarks that name this entry: every ref in `package.json`
    /// but `main`, whoever wrote it.
    pub bookmarks: Vec<String>,
}

/// Ask the canvas to show a point in its history (`None`: the base).
///
/// The history panel sends these, and `POST /goto` takes the same path — [`seek`] —
/// so a person and an agent moving through history cannot behave differently.
#[derive(Message, Debug, Clone)]
pub struct SeekTo(pub Option<String>);

/// Ask the canvas to make, rename or remove a bookmark: the window's history
/// panel sends these, and `POST /bookmark` takes the same authority call,
/// so a person and an agent bookmarking cannot behave differently.
#[derive(Message, Debug, Clone)]
pub struct BookmarkAsk(pub BookmarkChange);

/// A replay of the git history: keyframes shown one after another.
struct Replay {
    frames: Vec<live::Snapshot>,
    next: usize,
    timer: Timer,
    shown: wt::WorldManifest,
    /// Each frame's assets as its commit held them, materialized on a
    /// thread ahead of playback: commit → the root to resolve against, or
    /// why there is none.
    roots: std::collections::HashMap<String, Result<PathBuf, String>>,
    assets: Mutex<std::sync::mpsc::Receiver<(String, Result<PathBuf, String>)>>,
}

/// Writes `.live/endpoint.json` for its owner's eyes alone: `.live/` is
/// the owner's (0700) and the file too (0600), made afresh so a file left
/// by a crash keeps no wider mode.
fn write_endpoint(path: &Path, text: &str) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

/// Removes `.live/endpoint.json` when the app goes away.
#[derive(Resource)]
struct Endpoint(PathBuf);

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Open the folder, start the API, and add the canvas systems.
pub fn setup_live(app: &mut App, dir: &Path, review: bool) -> anyhow::Result<()> {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let world = LiveWorld::open(&dir).map_err(|e| anyhow::anyhow!("{e}"))?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    // 128 random bits: the token is all that stands between the world and
    // any process on this computer, so nothing about it can be guessed.
    let token: String = rand::random::<[u8; 16]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let (tx, rx) = channel();
    {
        let token = token.clone();
        std::thread::Builder::new()
            .name("live-api".into())
            .spawn(move || serve(listener, token, tx))?;
    }
    let endpoint = dir.join(live::LIVE).join("endpoint.json");
    write_endpoint(
        &endpoint,
        &serde_json::to_string_pretty(&json!({
            "url": url,
            "token": token,
            "pid": std::process::id(),
            "world": dir,
            "endpoints": endpoints(),
        }))?,
    )?;
    eprintln!(
        "[live] {} · revision {} · API {url} (see {}/AGENTS.md)",
        dir.display(),
        world.revision(),
        dir.display()
    );

    let (live, presentation) = canvas(world, rx, review)?;
    app.insert_resource(live)
        .insert_resource(presentation)
        .insert_resource(Endpoint(endpoint))
        .insert_resource(LiveEndpoint { url, token })
        .init_resource::<LiveHistory>()
        .init_resource::<LiveReview>()
        .init_resource::<RenderedPrimary>()
        .add_message::<SeekTo>()
        .add_message::<BookmarkAsk>()
        .add_message::<ReviewDecision>()
        .add_plugins((
            super::canvas_edit::CanvasEditPlugin,
            super::shots::ShotsPlugin,
            super::seed::SeedPlugin,
        ));
    app.add_systems(Update, review_keys.before(live_world))
        // One clock poses the frame, before the canvas applies what came in
        // (`live_world`). The person's own edits are not ordered against
        // it: a drag of an entity the time moves may show a frame late. In a
        // frame in which the canvas applied something, `pose_again` poses it
        // once more, before a picture or a selection reads it and before a
        // screenshot of a moment poses its own.
        .add_systems(
            Update,
            super::behaviors::present_tick
                .in_set(super::behaviors::Present)
                .before(live_world),
        )
        // After the frame's last propagation: the pose the renderer gets.
        .add_systems(
            PostUpdate,
            note_rendered.after(bevy::transform::TransformSystems::Propagate),
        )
        .add_systems(
            Update,
            inject_synthetic_input.before(super::canvas_edit::PersonEdits),
        )
        .add_systems(
            Update,
            (
                live_world,
                pose_again,
                live_view,
                capture_sampled_shots,
                perform_song,
            )
                .chain()
                .after(super::canvas_edit::PersonEdits),
        );
    if std::env::var("LOCALGPT_OFFSCREEN_SHOTS").is_ok_and(|v| v == "1") {
        app.add_systems(Update, offscreen_canvas);
    }
    Ok(())
}

/// The canvas's bookkeeping over an open package, and its presentation: the
/// document on screen, shown at the presentation clock's time.
fn canvas(
    world: LiveWorld,
    calls: Receiver<Call>,
    review: bool,
) -> anyhow::Result<(Live, super::behaviors::LivePresentation)> {
    // At main's tip, which is what the scene is built from — once a branch
    // has been committed, the last line is a branch's.
    let view = localgpt_world_editor::Editor::open_at(
        world.base().clone(),
        world.entries().to_vec(),
        world.main_tip().as_deref(),
    )
    .map_err(|e| anyhow::anyhow!("the history doesn't open as a tree: {e}"))?;
    let presentation = super::behaviors::LivePresentation::new(view.doc().to_manifest());
    let live = Live {
        camera: world.head_manifest().camera.clone(),
        world,
        view,
        calls: Mutex::new(calls),
        started: false,
        guard: Timer::from_seconds(0.5, TimerMode::Repeating),
        preview: None,
        shots: Vec::new(),
        sampled_shots: VecDeque::new(),
        shot_count: 0,
        deferred: Vec::new(),
        replay: None,
        history_dirty: true,
        bookmark_answer: BookmarkAnswer::default(),
        thumbs_dirty: true,
        pose_dirty: true,
        status: None,
        review: review || std::env::var("LOCALGPT_REVIEW").is_ok_and(|v| v == "1"),
        proposal: None,
        held: Vec::new(),
        proposals: Vec::new(),
        synthetic: std::env::var("LOCALGPT_SYNTHETIC_INPUT")
            .is_ok_and(|v| v == "1")
            .then(VecDeque::new),
    };
    Ok((live, presentation))
}

/// A pending proposal is decided from the keyboard: Enter accepts, Esc
/// rejects. A panel asks the same with [`ReviewDecision`].
fn review_keys(
    live: Res<Live>,
    keys: Res<ButtonInput<KeyCode>>,
    mut decisions: MessageWriter<ReviewDecision>,
) {
    if live.proposal.is_none() {
        return;
    }
    if keys.just_pressed(KeyCode::Enter) {
        decisions.write(ReviewDecision(true));
    } else if keys.just_pressed(KeyCode::Escape) {
        decisions.write(ReviewDecision(false));
    }
}

/// Show an agent's batch on the canvas without committing it: read as the
/// authority would, against the world on screen, applied to the scene, and
/// held for the person's decision.
fn propose(
    live: &mut Live,
    applier: &mut OpsApplier<'_, '_>,
    batch: Value,
    author: String,
) -> Reply {
    if let Some(pending) = &live.proposal {
        return Reply::status(
            409,
            json!({"result": "busy", "pending": pending.n,
                   "why": "an agent's proposal is on the canvas; it decides first"}),
        );
    }
    if live.replay.is_some() {
        return Reply::status(
            409,
            json!({"result": "busy", "why": "a replay is running; batches wait for it"}),
        );
    }
    let at = live.view.tip().map(str::to_string);
    if at.is_none() && !live.world.entries().is_empty() {
        return Reply::status(
            422,
            json!({"result": "rejected",
                   "errors": ["the canvas shows the base, which can't take an edit once there is history"]}),
        );
    }
    // A proposal builds on what the person is looking at — that is what
    // they review. A batch that names another entry is told so.
    if let Some(named) = batch.get("at").and_then(Value::as_str)
        && Some(named) != at.as_deref()
    {
        return Reply::status(
            422,
            json!({"result": "rejected",
                   "errors": [format!("review shows batches on the entry on screen ({}); send without \"at\", or ask the person to seek to {named}",
                                      at.as_deref().unwrap_or("the base"))]}),
        );
    }
    if let Some(expected) = batch.get("expected_revision").and_then(Value::as_u64)
        && expected != live.view.revision()
    {
        return Reply::status(
            422,
            json!({"result": "rejected",
                   "errors": [format!("the world is at revision {}, not {expected}: read it again, then decide again", live.view.revision())]}),
        );
    }
    let author = batch
        .get("author")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or(author);
    // A generator's run is shown as what it would make, and committed, once
    // accepted, as the run it is.
    let shown = live.world.expanded(at.as_deref(), &batch);
    let (ingested, run) = match shown
        .map_err(|refused| refused.errors)
        .and_then(
            |(shown, run)| match openworldformat::ingest(live.view.doc(), &shown) {
                Ok(ingested) => Ok((ingested, run)),
                Err(refused) => Err(refused.errors),
            },
        ) {
        Ok(ingested) => ingested,
        Err(errors) => {
            eprintln!("[live] refused: {}", errors.join(" · "));
            return Reply::status(422, json!({"result": "rejected", "errors": errors}));
        }
    };
    let changes = match run {
        Some(prefix) => vec![live::describe_run(&prefix, &ingested.ops)],
        None => live::describe_ops(&ingested.ops),
    };
    // A held preview ends: the proposal is read against the document, and
    // shown on it.
    let_go(live, applier);
    applier.apply_ops(&for_scene(&ingested.ops, live.world.dir()));
    let n = live.proposals.len() as u64 + 1;
    live.proposals.push(ProposalRecord {
        n,
        author: author.clone(),
        changes: changes.clone(),
        warnings: ingested.warnings.clone(),
        outcome: Outcome::Pending,
    });
    live.status = Some(format!(
        "{author} proposes: {} — Enter accepts, Esc rejects",
        changes.join(" · ")
    ));
    eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
    live.history_dirty = true;
    live.thumbs_dirty = true;
    live.preview = Some(Timer::from_seconds(0.8, TimerMode::Once));
    let warnings = ingested.warnings.clone();
    live.proposal = Some(Proposal {
        n,
        author,
        at,
        batch,
        shown: ingested.doc.to_manifest(),
        changes: changes.clone(),
    });
    Reply::status(
        202,
        json!({
            "result": "proposed",
            "proposal": n,
            "changes": changes,
            "warnings": warnings,
            "review": "the person sees this on the canvas; poll GET /proposals until it is accepted or rejected",
        }),
    )
}

/// The person's answer to the proposal on the canvas: put the scene back
/// to the document, then commit the batch for real — or not.
fn decide(live: &mut Live, applier: &mut OpsApplier<'_, '_>, accept: bool) {
    let Some(proposal) = live.proposal.take() else {
        return;
    };
    // Back to the document first: a commit moves the canvas by its own
    // delta, and the proposal's ops are already on it.
    let back = live::diff_manifests(&proposal.shown, &live.view.doc().to_manifest());
    applier.apply_ops(&for_scene(&back, live.world.dir()));
    live.thumbs_dirty = true;
    live.history_dirty = true;
    let what = proposal.changes.join(" · ");
    let outcome = if accept {
        match live.world.submit_at(
            proposal.at.as_deref(),
            &proposal.batch,
            &proposal.author,
            None,
        ) {
            Ok(done) => {
                follow(live, applier, &done);
                live.status = Some(status_line(&done, &what));
                eprintln!(
                    "[live] accepted · {}",
                    live.status.as_deref().unwrap_or_default()
                );
                Outcome::Accepted {
                    revision: done.revision,
                }
            }
            Err(refused) => {
                let why = refused.errors.join("; ");
                eprintln!("[live] refused: {why}");
                live.status = Some(format!("refused: {why}"));
                Outcome::Rejected { why }
            }
        }
    } else {
        live.status = Some(format!("rejected {}'s proposal: {what}", proposal.author));
        eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
        Outcome::Rejected {
            why: "rejected by the person".into(),
        }
    };
    if let Some(record) = live.proposals.iter_mut().find(|r| r.n == proposal.n) {
        record.outcome = outcome;
    }
}

/// Whether `id` hangs under any of `ids` in the document — a delete of the
/// ancestor takes it, so naming it too would no longer apply.
fn has_ancestor_in(doc: &openworldformat::WorldDoc, id: u64, ids: &HashSet<u64>) -> bool {
    let mut current = doc.get(id).and_then(|e| e.parent);
    let mut budget = 4096;
    while let Some(parent) = current {
        if ids.contains(&parent.0) {
            return true;
        }
        budget -= 1;
        if budget == 0 {
            return false;
        }
        current = doc.get(parent.0).and_then(|e| e.parent);
    }
    false
}

/// A name nobody holds: `base`, else `base-2`, `base-3`, …
fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !taken(name))
        .unwrap_or_else(|| base.to_string())
}

/// The batch that gathers siblings under a new empty at their centroid:
/// the spawn, then each member re-hung with the position that keeps it
/// where it stands. Members under different parents are refused — a
/// group is a thing in one frame.
fn group_ops(
    doc: &openworldformat::WorldDoc,
    members: &[Named],
) -> Result<(Value, String), String> {
    let mut parent: Option<Option<u64>> = None;
    let mut entities = Vec::with_capacity(members.len());
    for member in members {
        let Some(entity) = doc.get(member.id) else {
            return Err(format!("{} is not in the world on screen", member.name));
        };
        let under = entity.parent.map(|p| p.0);
        match parent {
            None => parent = Some(under),
            Some(seen) if seen != under => {
                return Err("group siblings: the selection hangs under different parents".into());
            }
            _ => {}
        }
        entities.push(entity);
    }
    let parent = parent.flatten();
    let count = entities.len() as f32;
    let mut centroid = [0.0f32; 3];
    for entity in &entities {
        for (axis, value) in centroid.iter_mut().zip(entity.transform.position) {
            *axis += value / count;
        }
    }
    let round = |v: [f32; 3]| v.map(|x| (x * 1000.0).round() / 1000.0);
    let centroid = round(centroid);
    let name = free_name("group", |n| doc.get_by_name(n).is_some());
    let mut ops = vec![json!({"SpawnEntity": {"entity": {
        "name": name, "parent": parent, "transform": {"position": centroid}}}})];
    for entity in &entities {
        let mut position = entity.transform.position;
        for (axis, origin) in position.iter_mut().zip(centroid) {
            *axis -= origin;
        }
        ops.push(json!({"ModifyEntity": {"id": entity.id.0, "patch": {
            "parent": name, "transform": {"position": round(position)}}}}));
    }
    Ok((Value::Array(ops), name))
}

/// Move the canvas to `tip` (`None`: the base) — the one seek path, used by
/// `POST /goto` and the history panel alike. A view move: nothing is written, and a
/// batch still lands on the head unless it names where it builds (`"at"`);
/// the canvas shows history, it does not rewrite it. Returns what changed,
/// for whoever asked.
fn seek(
    live: &mut Live,
    applier: &mut OpsApplier<'_, '_>,
    tip: Option<&str>,
) -> Result<Vec<String>, String> {
    if live.proposal.is_some() {
        return Err("an agent's proposal is on the canvas: accept or reject it first".into());
    }
    let delta = live.view.goto(tip).map_err(|e| e.to_string())?;
    note_camera(live, &delta.ops);
    applier.apply_ops(&for_scene(&delta.ops, live.world.dir()));
    // A held preview ends, as the entry sought stands it.
    let_go(live, applier);
    live.preview = Some(Timer::from_seconds(0.8, TimerMode::Once));
    live.history_dirty = true;
    live.thumbs_dirty = true;
    let changes = live::describe_ops(&delta.ops);
    eprintln!(
        "[live] sought {} · {}",
        live.view.tip().unwrap_or("the base"),
        changes.join(" · ")
    );
    Ok(changes)
}

/// Take a commit into the view, and into the scene if the canvas follows
/// it — when it builds on the entry on screen. Returns whether it did.
///
/// The delta comes from the view, not from the batch's ops: the canvas may
/// be scrubbed back, and what moves it from what it shows to the new entry
/// is not what the batch carried. If the view cannot take the entry at all
/// (a log it could not open as a tree), a commit on main falls back to the
/// batch's own ops — right while the canvas sits at the head, the only place
/// it can be without the view — and a branch is not drawn.
fn follow(live: &mut Live, applier: &mut OpsApplier<'_, '_>, done: &live::Committed) -> bool {
    live.history_dirty = true;
    live.thumbs_dirty = true;
    let ops = match live.view.observe(done.entry.clone()) {
        Ok(Some(delta)) => delta.ops,
        Ok(None) => return false,
        Err(e) => {
            eprintln!("[live] the view could not follow: {e}");
            if done.forked {
                return false;
            }
            done.ops.clone()
        }
    };
    note_camera(live, &ops);
    applier.apply_ops(&for_scene(&ops, live.world.dir()));
    live.preview = Some(Timer::from_seconds(0.8, TimerMode::Once));
    true
}

/// A `POST /bookmark` body as a change: `{"name", "at"}` makes one (`at`
/// an entry id, the head when absent), `{"rename": [old, new]}` renames
/// one, `{"remove": name}` removes one.
/// A body that names two of them is refused, as `/goto` refuses a tip and
/// a bookmark together: one change at a time.
fn bookmark_change(body: &Value) -> Result<BookmarkChange, String> {
    let text = |v: &Value| v.as_str().map(str::to_string);
    let named: Vec<&str> = ["name", "rename", "remove"]
        .into_iter()
        .filter(|member| body.get(member).is_some())
        .collect();
    if named.len() > 1 {
        return Err(format!(
            "one change at a time: \"{}\" and \"{}\" were both sent",
            named[0], named[1]
        ));
    }
    if let Some(pair) = body.get("rename") {
        return match pair.as_array().map(Vec::as_slice) {
            Some([from, to]) => match (text(from), text(to)) {
                (Some(from), Some(to)) => Ok(BookmarkChange::Rename { from, to }),
                _ => Err("\"rename\" is [old name, new name]".into()),
            },
            _ => Err("\"rename\" is [old name, new name]".into()),
        };
    }
    if let Some(name) = body.get("remove") {
        return text(name)
            .map(|name| BookmarkChange::Remove { name })
            .ok_or_else(|| "\"remove\" is a bookmark's name".into());
    }
    let name = body
        .get("name")
        .and_then(text)
        .ok_or("name the bookmark (\"name\"), or send \"rename\" or \"remove\"")?;
    let at = match body.get("at") {
        None | Some(Value::Null) => None,
        Some(at) => Some(text(at).ok_or("\"at\" is an entry id")?),
    };
    Ok(BookmarkChange::Make { name, at })
}

/// Why a bookmark change must wait, in every state where [`follow_git`]
/// defers a checkout: a replay, a proposal or a drag holds the canvas. A
/// bookmark writes `package.json` from what the authority holds, which is
/// the old checkout's while one waits to be followed; refusing it here
/// leaves the checkout's files as they are until the hold ends. The answer
/// is `/undo`'s and `/redo`'s, a 409 with the reason.
fn bookmark_held(live: &Live, dragging: bool) -> Option<Value> {
    if live.replay.is_some() {
        Some(json!({"result": "busy", "why": "a replay is running; bookmarks wait for it"}))
    } else if let Some(pending) = &live.proposal {
        Some(json!({"result": "busy", "pending": pending.n,
                    "why": "an agent's proposal is on the canvas; it decides first"}))
    } else if dragging {
        Some(json!({"result": "busy", "why": "a drag is in progress; release it first"}))
    } else {
        None
    }
}

/// One bookmark change through the authority, the window's and the API's.
fn change_bookmark(
    live: &mut Live,
    change: &BookmarkChange,
) -> Result<live::Bookmarked, Vec<String>> {
    match change {
        BookmarkChange::Make { name, at } => {
            // `"head"` is main's tip, as everywhere an id goes.
            let at = match at.as_deref() {
                Some("head") => live.world.main_tip(),
                _ => at.clone(),
            };
            live.world.bookmark(name, at.as_deref())
        }
        BookmarkChange::Rename { from, to } => live.world.rename_bookmark(from, to),
        BookmarkChange::Remove { name } => live.world.remove_bookmark(name),
    }
    .map_err(|refused| refused.errors)
}

/// What a bookmark change did, for the window's status line.
fn bookmark_said(done: &live::Bookmarked) -> String {
    let short: String = done
        .at
        .trim_start_matches("sha256:")
        .chars()
        .take(7)
        .collect();
    match (done.result, &done.was) {
        ("renamed", Some(was)) => format!("renamed bookmark \"{was}\" to \"{}\"", done.name),
        ("removed", _) => format!("removed bookmark \"{}\"", done.name),
        _ => format!("bookmarked {short} as \"{}\"", done.name),
    }
}

/// A checkout made under the open window: git's `HEAD` is not the commit
/// the committer last made, so the files on disk are another point of the
/// history. Reopen the package there and move the scene to its head — the
/// guard must not put the old head back over it. Returns whether `HEAD` had
/// moved: followed now, or left for the next tick while a drag, a proposal
/// or a replay holds the canvas.
fn follow_git(live: &mut Live, applier: &mut OpsApplier<'_, '_>, busy: bool) -> bool {
    if !live.world.git_moved() {
        return false;
    }
    if busy || live.proposal.is_some() || live.replay.is_some() {
        return true;
    }
    let before = live.view.doc().clone();
    let branch = live.world.git_branch().unwrap_or_else(|| "HEAD".into());
    let short: String = live
        .world
        .git_head()
        .unwrap_or_default()
        .chars()
        .take(7)
        .collect();
    live.history_dirty = true;
    if let Err(e) = live.world.reopen() {
        live.world.acknowledge_git();
        live.status = Some(format!(
            "refused: git moved to {branch} ({short}), which doesn't open as a live package: {e}"
        ));
        eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
        return true;
    }
    match localgpt_world_editor::Editor::open_at(
        live.world.base().clone(),
        live.world.entries().to_vec(),
        live.world.main_tip().as_deref(),
    ) {
        Ok(view) => live.view = view,
        Err(e) => {
            live.status = Some(format!(
                "refused: the history at {branch} ({short}) doesn't open as a tree: {e}"
            ));
            eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
            return true;
        }
    }
    let delta = localgpt_world_editor::delta_between(&before, live.view.doc());
    note_camera(live, &delta.ops);
    applier.apply_ops(&for_scene(&delta.ops, live.world.dir()));
    live.thumbs_dirty = true;
    live.preview = Some(Timer::from_seconds(0.8, TimerMode::Once));
    live.status = Some(format!(
        "git moved to {branch} ({short}); the canvas followed to revision {}",
        live.world.revision()
    ));
    eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
    true
}

/// `POST /undo` and `POST /redo`: `at` (an entry id; the head when absent),
/// `author`, and `own` (only that author's own entries count) — each from
/// the query or the body, a query winning, since the MCP shim sends a body.
fn take_back(live: &mut Live, applier: &mut OpsApplier<'_, '_>, call: &Call, redo: bool) -> Reply {
    let body: Value = serde_json::from_slice(&call.body).unwrap_or(Value::Null);
    let text =
        |key: &str| param(&call.query, key).or_else(|| body.get(key)?.as_str().map(str::to_string));
    let at = text("at");
    let author = text("author").unwrap_or_else(|| "you".into());
    let own = param(&call.query, "own")
        .map(|v| v == "1" || v == "true")
        .or_else(|| body.get("own")?.as_bool())
        .unwrap_or(false);
    let outcome = if redo {
        live.world.redo_at(at.as_deref(), &author, scope_of(own))
    } else {
        live.world
            .undo_scoped(at.as_deref(), &author, scope_of(own))
    };
    match outcome {
        Ok(done) => {
            let on_screen = follow(live, applier, &done);
            // The same receipt a batch gets, so a reader parses one shape.
            Reply::ok(live::receipt(&done, live.world.main_tip(), Some(on_screen)))
        }
        Err(refused) => Reply::status(409, json!({"result": "rejected", "errors": refused.errors})),
    }
}

fn scope_of(own: bool) -> live::UndoScope {
    if own {
        live::UndoScope::Own
    } else {
        live::UndoScope::Anyone
    }
}

/// The camera the ops set, if any — the last word among them.
fn camera_in(ops: &[wt::EditOp]) -> Option<wt::CameraDef> {
    let mut found = None;
    for op in ops {
        match op {
            wt::EditOp::SetCamera { camera } => found = Some(camera.clone()),
            wt::EditOp::ModifyWorld { patch } => {
                if let Some(Some(camera)) = &patch.camera {
                    found = Some(camera.clone());
                }
            }
            wt::EditOp::Batch { ops } => {
                if let Some(camera) = camera_in(ops) {
                    found = Some(camera);
                }
            }
            _ => {}
        }
    }
    found
}

/// A committed camera op moves the canvas's camera on the next frame — the
/// scene applier leaves cameras alone, since a guest's op is the document's
/// default view, not the host's eyes; here the document is what the person
/// is looking at.
fn note_camera(live: &mut Live, ops: &[wt::EditOp]) {
    if let Some(camera) = camera_in(ops) {
        live.camera = Some(camera);
    }
}

/// A value for a reply, through text: `serde_json::to_value` widens an f32
/// to its f64 (0.55 arrives as 0.550000011920929), while the text form is
/// the f32's shortest decimal — what `manifest.json` holds, so a reader
/// diffing the two sees the same numbers.
fn clean_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_string(value)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The person at the keyboard, as the history names them.
pub fn person() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "you".into())
}

/// One line for the history about a commit.
fn status_line(done: &live::Committed, what: &str) -> String {
    format!(
        "r{} - {} - {}{}",
        done.revision,
        done.entry.author.name,
        what,
        if done.forked { " (a branch)" } else { "" }
    )
}

/// Commit a person's intent at the entry on screen — so an edit while the
/// canvas shows an earlier point starts a branch there — and follow it.
/// A refused gesture is put back from the document on screen: a replayed
/// frame or a proposal while one holds the canvas.
fn person_edit(
    live: &mut Live,
    applier: &mut OpsApplier<'_, '_>,
    selection: Option<&mut InspectorSelection>,
    intent: PersonIntent,
) {
    live.history_dirty = true;
    live.thumbs_dirty = true;
    // What the gesture or the panel moved ahead of the document, to put
    // back where the document on screen stands it on a refusal.
    let restore: Vec<u64> = match &intent {
        PersonIntent::Transform(moves) => moves.iter().map(|m| m.id).collect(),
        PersonIntent::Patch { edits, .. } => edits.iter().map(|e| e.id).collect(),
        PersonIntent::Reparent { moved, .. } => moved.iter().map(|m| m.id).collect(),
        _ => Vec::new(),
    };
    // A held preview ends here: this is the commit it lets go as, or another
    // edit, and either way the document shows again.
    let_go(live, applier);
    let refuse = |live: &mut Live, applier: &mut OpsApplier<'_, '_>, why: String| {
        put_back(live, applier, &restore);
        eprintln!("[live] refused: {why}");
        live.status = Some(format!("refused: {why}"));
    };
    if live.replay.is_some() {
        return refuse(
            live,
            applier,
            "a replay is running; edits wait for it".into(),
        );
    }
    if live.proposal.is_some() {
        return refuse(
            live,
            applier,
            "an agent's proposal is on the canvas: accept or reject it first (Enter / Esc)".into(),
        );
    }
    let at = live.view.tip().map(str::to_string);
    if at.is_none() && !live.world.entries().is_empty() {
        // An entry always builds on an entry once there is history; the
        // format has no way to say "on the base" after the first line.
        return refuse(
            live,
            applier,
            "the base can't take an edit once there is history; step to an entry first".into(),
        );
    }
    let author = person();
    let submit = |live: &mut Live, ops: Value, what: &str| {
        let batch = json!({"ops": ops, "message": what});
        live.world
            .submit_at(at.as_deref(), &batch, &author, None)
            .map_err(|r| r.errors.join("; "))
    };
    // After a spawn, select what was made: this one first, the rest after.
    let mut select_name = None;
    let (outcome, what) = match intent {
        PersonIntent::Transform(moves) => {
            let doc = live.view.doc();
            let mut ops = Vec::with_capacity(moves.len());
            let mut verbs: Vec<String> = Vec::new();
            let mut names = Vec::new();
            for moved in &moves {
                let Some(current) = doc.get(moved.id).map(|e| e.transform.clone()) else {
                    return refuse(
                        live,
                        applier,
                        format!("{} is not in the world on screen", moved.name),
                    );
                };
                let patch = gesture_patch(&current, moved.position, moved.turn, moved.scale_by);
                if patch.is_empty() {
                    continue;
                }
                let verb = gesture_verbs(&patch);
                if !verbs.contains(&verb) {
                    verbs.push(verb);
                }
                names.push(moved.name.clone());
                ops.push(json!({"ModifyEntity": {"id": moved.id, "patch": {"transform": patch}}}));
            }
            if ops.is_empty() {
                // A drag that ended where it began.
                return;
            }
            let what = format!("{} {}", verbs.join(", "), names.join(", "));
            (submit(live, Value::Array(ops), &what), what)
        }
        PersonIntent::Delete(targets) => {
            // Deleting a parent takes its children: one named too would no
            // longer apply by the time its turn came.
            let doc = live.view.doc();
            let ids: HashSet<u64> = targets.iter().map(|t| t.id).collect();
            let roots: Vec<&Named> = targets
                .iter()
                .filter(|t| !has_ancestor_in(doc, t.id, &ids))
                .collect();
            let what = format!(
                "delete {}",
                roots
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let ops: Vec<Value> = roots
                .iter()
                .map(|t| json!({"DeleteEntity": {"id": t.id}}))
                .collect();
            (submit(live, Value::Array(ops), &what), what)
        }
        PersonIntent::Duplicate(ids) => {
            let doc = live.view.doc();
            let mut ops = Vec::with_capacity(ids.len());
            let mut names = Vec::new();
            let mut minted: Vec<String> = Vec::new();
            for id in ids {
                let Some(original) = doc.get(id).cloned() else {
                    return refuse(
                        live,
                        applier,
                        "that entity is not in the world on screen".into(),
                    );
                };
                let name = copy_name(&original.name.0, |n| {
                    doc.get_by_name(n).is_some() || minted.iter().any(|m| m == n)
                });
                let mut entity = serde_json::to_value(&original).unwrap_or_default();
                if let Some(object) = entity.as_object_mut() {
                    object.remove("id");
                    object.insert("name".into(), json!(name));
                }
                let mut position = original.transform.position;
                position[0] += 1.0;
                entity["transform"]["position"] = json!(position);
                names.push(original.name.0.clone());
                if select_name.is_none() {
                    select_name = Some(name.clone());
                }
                minted.push(name);
                ops.push(json!({"SpawnEntity": {"entity": entity}}));
            }
            let what = format!("duplicate {}", names.join(", "));
            (submit(live, Value::Array(ops), &what), what)
        }
        PersonIntent::Group(members) => match group_ops(live.view.doc(), &members) {
            Ok((ops, group)) => {
                let what = format!(
                    "group {} as {group}",
                    members
                        .iter()
                        .map(|m| m.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                select_name = Some(group);
                (submit(live, ops, &what), what)
            }
            Err(why) => return refuse(live, applier, why),
        },
        PersonIntent::Patch { edits, what } => {
            let doc = live.view.doc();
            if let Some(gone) = edits.iter().find(|e| doc.get(e.id).is_none()) {
                return refuse(
                    live,
                    applier,
                    format!("{} is not in the world on screen", gone.name),
                );
            }
            let ops: Vec<Value> = edits
                .iter()
                .map(|e| json!({"ModifyEntity": {"id": e.id, "patch": e.patch}}))
                .collect();
            (submit(live, Value::Array(ops), &what), what)
        }
        PersonIntent::World { patch, what } => (
            submit(live, json!([{"ModifyWorld": {"patch": patch}}]), &what),
            what,
        ),
        PersonIntent::Reparent {
            moved,
            parent,
            keep_offset,
        } => match reparent_ops(live.view.doc(), &moved, parent.as_ref(), keep_offset) {
            // Everything already hangs there.
            Ok(None) => return,
            Ok(Some(ops)) => {
                let names = moved
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let what = match &parent {
                    Some(parent) => format!("put {names} in {}", parent.name),
                    None => format!("unparent {names}"),
                };
                (submit(live, ops, &what), what)
            }
            Err(why) => return refuse(live, applier, why),
        },
        PersonIntent::Seed { ask, what } => {
            match generate::seed_ask(live.seed_run().as_ref(), &ask) {
                Ok(work) => {
                    let batch = json!({"run": work.run, "message": what});
                    let done = live
                        .world
                        .submit_at(at.as_deref(), &batch, &author, None)
                        .map_err(|r| r.errors.join("; "));
                    (done, what)
                }
                Err(why) => return refuse(live, applier, why),
            }
        }
        PersonIntent::Undo { own } => (
            live.world
                .undo_scoped(at.as_deref(), &author, scope_of(own))
                .map_err(|r| r.errors.join("; ")),
            "undo".to_string(),
        ),
        PersonIntent::Redo => (
            live.world
                .redo_at(at.as_deref(), &author, live::UndoScope::Own)
                .map_err(|r| r.errors.join("; ")),
            "redo".to_string(),
        ),
    };
    match outcome {
        Ok(done) => {
            follow(live, applier, &done);
            let what = match done.warnings.first() {
                Some(w) if what == "undo" || what == "redo" => w.clone(),
                _ => what,
            };
            live.status = Some(status_line(&done, &what));
            eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
            if let (Some(name), Some(selection)) = (select_name, selection) {
                let primary = done
                    .spawned
                    .get(&name)
                    .and_then(|id| applier.entity_of(*id));
                let others: Vec<Entity> = done
                    .spawned
                    .iter()
                    .filter(|(n, _)| **n != name)
                    .filter_map(|(_, id)| applier.entity_of(*id))
                    .collect();
                selection.set(primary);
                selection.others = others;
            }
        }
        Err(why) => refuse(live, applier, why),
    }
}

/// A panel's held edit on the canvas: each entity as its patch would
/// leave it, folded as the authority folds a batch, applied to the scene
/// and held, so the clock draws it too ([`on_screen`]). Nothing is
/// committed, and the next thing the canvas applies — the commit the drag
/// lets go as, a seek, a proposal, a replay — shows the document again; so
/// does a preview of the values the document holds. While a replay or a
/// proposal holds the canvas, a preview waits for it. `true` when what the
/// canvas shows changed.
fn person_preview(live: &mut Live, applier: &mut OpsApplier<'_, '_>, edits: &[Patched]) -> bool {
    if live.replay.is_some() || live.proposal.is_some() {
        return false;
    }
    let ops: Vec<wt::EditOp> = edits
        .iter()
        .filter_map(|edit| {
            let entity = live.view.doc().get(edit.id)?;
            let shown = previewed(entity, &edit.patch)?;
            let touched = |field: &str| edit.patch.get(field).is_some();
            Some(wt::EditOp::ModifyEntity {
                id: entity.id,
                patch: wt::EntityPatch {
                    name: touched("name").then(|| shown.name.clone()),
                    transform: touched("transform").then(|| shown.transform.clone()),
                    shape: touched("shape").then(|| shown.shape.clone()),
                    material: touched("material").then(|| shown.material.clone()),
                    light: touched("light").then(|| shown.light.clone()),
                    ..Default::default()
                },
            })
        })
        .collect();
    if !ops.is_empty() {
        applier.apply_ops(&for_scene(&ops, live.world.dir()));
    }
    // Held only while it differs from the document: a preview of the values
    // the document holds is the hand letting go.
    let differs = edits.iter().any(|edit| {
        live.view.doc().get(edit.id).is_some_and(|entity| {
            previewed(entity, &edit.patch).is_some_and(|shown| shown != *entity)
        })
    });
    let held = if differs { edits.to_vec() } else { Vec::new() };
    let changed = held != live.held;
    live.held = held;
    changed
}

/// End a held preview: what it moved goes back where the document on
/// screen stands it. A commit, a seek, a proposal or a replay does this.
fn let_go(live: &mut Live, applier: &mut OpsApplier<'_, '_>) {
    // The hold is taken before anything is put back: the document on
    // screen folds a held preview in, and would put the previewed values
    // back in place.
    let held: Vec<u64> = std::mem::take(&mut live.held)
        .iter()
        .map(|edit| edit.id)
        .collect();
    put_back(live, applier, &held);
}

/// Put these entities of the scene back where the document on screen
/// stands them ([`on_screen`]): what a gesture, a panel or a preview moved
/// ahead of it. During a replay that is the replayed frame, and during a
/// proposal the proposal, with what it spawns.
fn put_back(live: &Live, applier: &mut OpsApplier<'_, '_>, ids: &[u64]) {
    if ids.is_empty() {
        return;
    }
    let shown = on_screen(live);
    let ops: Vec<wt::EditOp> = ids
        .iter()
        .filter_map(|id| shown.entities.iter().find(|entity| entity.id.0 == *id))
        .map(|entity| wt::EditOp::ModifyEntity {
            id: entity.id,
            patch: wt::EntityPatch {
                name: Some(entity.name.clone()),
                transform: Some(entity.transform.clone()),
                parent: Some(entity.parent),
                // A shape only where there is one: clearing it would
                // take a mesh's away.
                shape: entity.shape.clone().map(Some),
                material: Some(entity.material.clone()),
                light: Some(entity.light.clone()),
                ..Default::default()
            },
        })
        .collect();
    if !ops.is_empty() {
        applier.apply_ops(&for_scene(&ops, live.world.dir()));
    }
}

/// An entity as a held edit shows it: the fields a preview draws (name,
/// transform, shape, material, light) as the patch leaves them, the rest as
/// the document holds them. `None` for a patch that does not read.
fn previewed(entity: &wt::WorldEntity, patch: &Value) -> Option<wt::WorldEntity> {
    let mut shown = entity.clone();
    let patched = live::patched_entity(&shown, patch).ok()?;
    let touched = |field: &str| patch.get(field).is_some();
    if touched("name") {
        shown.name = patched.name;
    }
    if touched("transform") {
        shown.transform = patched.transform;
    }
    if touched("shape") {
        shown.shape = patched.shape;
    }
    if touched("material") {
        shown.material = patched.material;
    }
    if touched("light") {
        shown.light = patched.light;
    }
    Some(shown)
}

/// The document the scene shows: the replayed frame during a replay, else
/// the pending proposal, else the entry on screen with a held preview
/// folded in. What the presentation samples, so what the clock draws and
/// what a timed screenshot pictures, and where [`put_back`] stands an
/// entity again; never what a commit or the lint reads.
fn on_screen(live: &Live) -> wt::WorldManifest {
    if let Some(replay) = &live.replay {
        return replay.shown.clone();
    }
    if let Some(proposal) = &live.proposal {
        return proposal.shown.clone();
    }
    let mut manifest = live.view.doc().to_manifest();
    for edit in &live.held {
        let Some(shown) = live
            .view
            .doc()
            .get(edit.id)
            .and_then(|entity| previewed(entity, &edit.patch))
        else {
            continue;
        };
        if let Some(slot) = manifest.entities.iter_mut().find(|e| e.id == shown.id) {
            *slot = shown;
        }
    }
    manifest
}

/// The batch hanging `moved` under `parent` (`None`: at the top), each
/// standing where it stood: its new transform is its place in the world
/// seen from the new parent — the document's transforms composed, not the
/// scene's, which the song and behaviors move. With `keep_offset` the
/// transforms stay as they are, and the new parent carries them. `None`
/// when everything already hangs there. A parent inside what it would
/// hold is the authority's to refuse, in its own words.
fn reparent_ops(
    doc: &openworldformat::WorldDoc,
    moved: &[Named],
    parent: Option<&Named>,
    keep_offset: bool,
) -> Result<Option<Value>, String> {
    if let Some(parent) = parent
        && doc.get(parent.id).is_none()
    {
        return Err(format!("{} is not in the world on screen", parent.name));
    }
    let under = parent.map(|p| p.id);
    let frame = under.map_or(GlobalTransform::IDENTITY, |id| placed(doc, id));
    let mut ops = Vec::with_capacity(moved.len());
    for m in moved {
        let Some(entity) = doc.get(m.id) else {
            return Err(format!("{} is not in the world on screen", m.name));
        };
        if entity.parent.map(|p| p.0) == under {
            continue;
        }
        let mut patch = json!({ "parent": under });
        if !keep_offset {
            let local = placed(doc, m.id).reparented_to(&frame);
            let t = localgpt_world_bevy::world_transform(&local, entity.transform.visible);
            patch["transform"] = json!({
                "position": t.position.map(|v| rounded(v, 1000.0)),
                "rotation_degrees": t.rotation_degrees.map(|v| rounded(v, 100.0)),
                "scale": t.scale.map(|v| rounded(v, 1000.0)),
            });
        }
        ops.push(json!({"ModifyEntity": {"id": m.id, "patch": patch}}));
    }
    Ok((!ops.is_empty()).then_some(Value::Array(ops)))
}

/// Where an entity stands in the world by its document: its transform and
/// every parent's, composed.
fn placed(doc: &openworldformat::WorldDoc, id: u64) -> GlobalTransform {
    let mut chain = Vec::new();
    let mut at = doc.get(id);
    while let Some(entity) = at {
        chain.push(localgpt_world_bevy::transform(&entity.transform));
        // A folded document has no cycle; this only stops a broken one.
        if chain.len() > doc.len() {
            break;
        }
        at = entity.parent.and_then(|p| doc.get(p.0));
    }
    chain
        .into_iter()
        .rev()
        .fold(GlobalTransform::IDENTITY, |placed, t| {
            placed.mul_transform(t)
        })
}

/// Rounded, then read as the f32's shortest decimal — widening an f32 to
/// JSON's f64 directly writes 2.122999906539917 for 2.123. The `+ 0.0`
/// turns a -0.0 into 0.0.
fn rounded(v: f32, by: f32) -> f64 {
    let r = (v * by).round() / by + 0.0;
    r.to_string().parse().unwrap_or(f64::from(r))
}

/// The transform patch a gesture makes, from the document's current value:
/// the position the canvas left it at, a turn (in the parent's frame), a
/// scale along the entity's own axes. Only what changed, rounded so the
/// log reads (mm, 0.01°).
fn gesture_patch(
    current: &wt::WorldTransform,
    position: Option<[f32; 3]>,
    turn: Quat,
    scale_by: [f32; 3],
) -> serde_json::Map<String, Value> {
    let round = rounded;
    let mut patch = serde_json::Map::new();
    if let Some(p) = position {
        let p = p.map(|v| round(v, 1000.0));
        if p.iter()
            .zip(current.position)
            .any(|(a, b)| (a - f64::from(b)).abs() > 1e-4)
        {
            patch.insert("position".into(), json!(p));
        }
    }
    // A full circle is no turn: the angle to the identity is the short way.
    if turn.angle_between(Quat::IDENTITY).to_degrees() > 1e-3 {
        patch.insert(
            "rotation_degrees".into(),
            json!(turned(current.rotation_degrees, turn).map(|v| round(v, 100.0))),
        );
    }
    if scale_by.iter().any(|by| (by - 1.0).abs() > 1e-4) {
        let scaled: Vec<f64> = current
            .scale
            .iter()
            .zip(scale_by)
            .map(|(s, by)| round(s * by, 1000.0))
            .collect();
        patch.insert("scale".into(), json!(scaled));
    }
    patch
}

/// Apply a turn to XYZ angles. A turn about the vertical on an untilted
/// body is the yaw plus the turn, kept in (-180, 180], so the angles keep
/// their form; otherwise the rotations are composed and read back as the
/// format's XYZ angles — what the canvas previewed either way.
fn turned(rotation: [f32; 3], turn: Quat) -> [f32; 3] {
    let wrap = |d: f32| {
        let w = (d + 180.0).rem_euclid(360.0) - 180.0;
        if w == -180.0 { 180.0 } else { w }
    };
    let (axis, angle) = turn.to_axis_angle();
    let about_vertical = axis.x.abs() < 1e-4 && axis.z.abs() < 1e-4;
    if about_vertical && rotation[0].abs() < 1e-3 && rotation[2].abs() < 1e-3 {
        let yaw = angle.to_degrees() * axis.y.signum();
        return [rotation[0], wrap(rotation[1] + yaw), rotation[2]];
    }
    let [x, y, z] = rotation.map(f32::to_radians);
    let q = turn * Quat::from_euler(EulerRot::XYZ, x, y, z);
    let (x, y, z) = q.to_euler(EulerRot::XYZ);
    [x, y, z].map(f32::to_degrees)
}

fn gesture_verbs(patch: &serde_json::Map<String, Value>) -> String {
    let verbs: Vec<&str> = [
        ("position", "move"),
        ("rotation_degrees", "turn"),
        ("scale", "scale"),
    ]
    .iter()
    .filter(|(key, _)| patch.contains_key(*key))
    .map(|(_, verb)| *verb)
    .collect();
    verbs.join(" and ")
}

/// A free name for a copy: `lighthouse` → `lighthouse 2`, `lighthouse 2` →
/// `lighthouse 3`, skipping any taken.
fn copy_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (base, first) = match name.rsplit_once(' ') {
        Some((base, n)) => match n.parse::<u32>() {
            Ok(n) => (base, n + 1),
            Err(_) => (name, 2),
        },
        None => (name, 2),
    };
    (first..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| format!("{name} copy"))
}

/// The rail's snapshot of the history, from the view.
fn publish(live: &Live) -> LiveHistory {
    let tips: std::collections::HashSet<&str> = live.view.tips().into_iter().collect();
    let head = live.world.main_tip();
    // Walked once, the first time; each commit after adds its own.
    let counts = live.view.entity_counts();
    let mut bookmarks: std::collections::HashMap<String, Vec<String>> = Default::default();
    for (name, id) in live.world.bookmarks() {
        bookmarks.entry(id).or_default().push(name);
    }
    LiveHistory {
        rows: live
            .view
            .history()
            .iter()
            .map(|e| HistoryRow {
                id: e.id.to_string(),
                parent: e.entry.parent.clone(),
                revision: e.entry.revision,
                author: e.entry.author.name.clone(),
                summary: live::changes_of(&e.entry).join(", "),
                message: e.entry.message.clone(),
                timestamp_ms: e.entry.timestamp_ms,
                tip: tips.contains(e.id),
                head: head.as_deref() == Some(e.id),
                entities: counts.get(e.index).copied().flatten(),
                bookmarks: bookmarks.get(e.id).cloned().unwrap_or_default(),
            })
            .collect(),
        current: live.view.tip().map(str::to_string),
        status: live.status.clone(),
        bookmark_answer: live.bookmark_answer.clone(),
    }
}

/// The strip's snapshot of the shot list, from the document on screen:
/// the cameras carrying a `shot`, in `shot.order`, each with its
/// derived row. Same cadence as [`publish`] — a seek shows that
/// point's shots, not the head's.
fn publish_shots(live: &Live) -> super::shots::LiveShots {
    let manifest = live.view.doc().to_manifest();
    let shots = localgpt_previs::shots::shot_list(&manifest)
        .into_iter()
        .filter_map(|row| {
            let entity = live.view.doc().get(row.entity_id)?.clone();
            Some(super::shots::ShotEntry { entity, row })
        })
        .collect();
    super::shots::LiveShots { shots, manifest }
}

/// The review's snapshot: the pending proposal, with the shot list of the
/// world it would make.
fn publish_review(live: &Live) -> LiveReview {
    LiveReview {
        pending: live.proposal.as_ref().map(|proposal| PendingReview {
            n: proposal.n,
            author: proposal.author.clone(),
            changes: proposal.changes.clone(),
            entities: live::diff_manifests(&live.view.doc().to_manifest(), &proposal.shown)
                .iter()
                .filter_map(|op| match op {
                    wt::EditOp::ModifyEntity { id, .. } | wt::EditOp::DeleteEntity { id } => {
                        Some(id.0)
                    }
                    _ => None,
                })
                .collect(),
            shots: localgpt_previs::shots::shot_list(&proposal.shown),
        }),
    }
}

/// The canvas performs its document's song, as a loaded world does: the
/// curves drive the modulations, and the file in the package's `assets/`
/// plays. Seeking to an entry with another song, or none, changes it; an
/// entry that only revises the curves leaves the song playing where it is.
fn perform_song(
    live: Res<Live>,
    shots: Res<super::shots::LiveShots>,
    mut soundtrack: ResMut<localgpt_world_bevy::modulation::Soundtrack>,
    audio: Option<ResMut<super::audio::AudioEngine>>,
) {
    if !shots.is_changed() || soundtrack.def == shots.manifest.soundtrack {
        return;
    }
    let file = |def: &Option<wt::SoundtrackDef>| def.as_ref().and_then(|song| song.path.clone());
    let same_file = file(&soundtrack.def) == file(&shots.manifest.soundtrack);
    soundtrack.def = shots.manifest.soundtrack.clone();
    if same_file {
        return;
    }
    if let Some(mut audio) = audio {
        match file(&soundtrack.def) {
            Some(path) => audio.play_soundtrack(live.world.dir().join("assets").join(path)),
            None => audio.stop_soundtrack(),
        }
    }
}

const ENDPOINTS: &[(&str, &str)] = &[
    (
        "GET /world",
        "the head as a manifest (manifest.json); ?tip=current for the entry the window shows, ?tip=<id> for any entry, ?tip=null for the base, ?bookmark=<name> for a bookmark's entry",
    ),
    (
        "POST /input",
        "tests only, with LOCALGPT_SYNTHETIC_INPUT=1: {\"events\": [{\"cursor\": [x, y]}, {\"button\": \"left\", \"pressed\": true}, {\"key\": \"Enter\", \"pressed\": false}]} — a person's input synthesized, one event per frame; GET /selection reports the handles' window positions",
    ),
    (
        "POST /ops",
        "a batch of edit ops: [op, ...] or {\"ops\": [...], \"author\": ..., \"message\": ..., \"at\": ..., \"expected_revision\": ...} — \"at\" names the entry to build on (default: the head); an earlier one starts a branch; \"expected_revision\" is the revision you read, and a world that moved since refuses the batch",
    ),
    (
        "POST /undo",
        "undo the head's newest change (appends its inverse): {\"author\": ..., \"own\": true (your own newest), \"at\": id (on that entry's path, as a branch)}",
    ),
    (
        "POST /redo",
        "take the newest undo back (appends the undo's inverse); {\"author\": ..., \"own\": true, \"at\": id} as /undo",
    ),
    (
        "GET /refusals",
        "what was tried outside the API and did not take: direct writes the committer put back (.live/refusals.jsonl, created on the first)",
    ),
    (
        "GET /log",
        "the history: id, parent, revision, author, message, changes, entities (how many the world holds there) — which entry is the head, and the bookmarks (name to entry id)",
    ),
    (
        "GET /proposals",
        "with review on, a batch waits on the canvas for the person (POST /ops replies 202 \"proposed\"): each proposal's status — pending, accepted with its revision, or rejected with why",
    ),
    (
        "GET /verify",
        "check that the head's fold equals manifest.json and every placed entity's mesh and texture its hash",
    ),
    (
        "GET /screenshot",
        "render the view now, or one moment (?time_s=<seconds>) through one camera (&camera=<name or id>: its name, or its id as #5, written %235 in a URL; a bare number that is no entity's name is read as an id) without moving the person's camera, the selected shot or the playhead; the actors on screen stand at that moment for the few frames it takes, and what the song's modulations drive stays at the playhead; replies once the PNG is written, with its path, time_s and camera",
    ),
    ("GET /selection", "what the person has selected"),
    (
        "POST /replay",
        "replay the git history commit by commit (?rev=branch&seconds=0.8)",
    ),
    (
        "GET /tips",
        "every branch end in the history, which one is the head, and where the canvas is",
    ),
    (
        "GET /runs",
        "every generator's run in the history (a seed world's settings, number and program), and which stand in the head; POST /ops takes {\"run\": {...}} in place of \"ops\"",
    ),
    (
        "POST /goto",
        "move the canvas to an entry ({\"tip\": \"id\"}, or null for the base), or to a bookmark ({\"bookmark\": \"name\"}) — a view move; nothing is written",
    ),
    (
        "POST /bookmark",
        "name a version: {\"name\": ..., \"at\": id (default the head)}; {\"rename\": [old, new]}; {\"remove\": name}. Writes package.json alone: no log entry; main is the head's and refused",
    ),
    (
        "GET /board",
        "the previs board as a printable page: ?tip=<id> (default the entry on screen, \"head\" for main's tip); &vs=<id> puts the two side by side, changed shots marked",
    ),
];

fn endpoints() -> Value {
    Value::Object(
        ENDPOINTS
            .iter()
            .map(|(route, what)| (route.to_string(), json!(what)))
            .collect(),
    )
}

/// The world side: first build, ops, undo, replays, guarding manifest.json.
#[allow(clippy::too_many_arguments)] // a Bevy system; the repo's convention
pub(super) fn live_world(
    time: Res<Time>,
    mut live: ResMut<Live>,
    mut applier: OpsApplier,
    mut snapshot: ResMut<LiveHistory>,
    mut shots_snapshot: ResMut<super::shots::LiveShots>,
    mut review: ResMut<LiveReview>,
    mut presentation: ResMut<super::behaviors::LivePresentation>,
    mut thumbs_dirty: ResMut<super::shots::ThumbsDirty>,
    mut seeks: MessageReader<SeekTo>,
    mut bookmark_asks: MessageReader<BookmarkAsk>,
    mut intents: MessageReader<PersonIntent>,
    mut previews: MessageReader<PersonPreview>,
    mut shot_ops: MessageReader<super::shots::ShotOps>,
    mut decisions: MessageReader<ReviewDecision>,
    mut selection: Option<ResMut<InspectorSelection>>,
    gesture: Option<Res<super::canvas_edit::CanvasGesture>>,
) {
    let live = &mut *live;
    if !live.started {
        live.started = true;
        // Start empty, as a replay does: the startup scene's defaults would
        // collide with the world's ids.
        applier.rebuild_scene(&[]);
        applier.set_world_dir(live.world.dir());
        let manifest = live.world.head_manifest().clone();
        let entities: Vec<wt::WorldEntity> = manifest
            .entities
            .iter()
            .map(|e| for_scene_entity(e, live.world.dir()))
            .collect();
        applier.spawn_all(&entities);
        if let Some(env) = manifest.environment {
            applier.apply_ops(&[wt::EditOp::SetEnvironment { env }]);
        }
        live.preview = Some(Timer::from_seconds(1.5, TimerMode::Once));
        return;
    }

    let calls: Vec<Call> = live
        .calls
        .lock()
        .map(|rx| rx.try_iter().collect())
        .unwrap_or_default();
    for call in calls {
        let (method, path) = (call.method.clone(), call.path.clone());
        let reply = match (method.as_str(), path.as_str()) {
            ("GET", "/" | "") => Reply::ok(json!({ "endpoints": endpoints() })),
            // The head — or `?tip=current`, the entry the window shows,
            // which `manifest.json` is not while the person looks back.
            // A bookmark's world, by its name — never where an id goes.
            ("GET", "/world") if param(&call.query, "bookmark").is_some() => {
                let name = param(&call.query, "bookmark").unwrap_or_default();
                if param(&call.query, "tip").is_some() {
                    Reply::status(400, json!({"error": "name a tip or a bookmark, not both"}))
                } else {
                    match live.world.bookmark_at(&name) {
                        Err(why) => Reply::status(404, json!({ "error": why })),
                        Ok(tip) => match openworldformat::fold_path(
                            live.world.base(),
                            live.world.entries(),
                            Some(&tip),
                        ) {
                            Ok((doc, _)) => Reply::ok(clean_json(&doc.to_manifest())),
                            Err(e) => Reply::status(
                                404,
                                json!({"error": format!("bookmark \"{name}\" names {tip}: {e}")}),
                            ),
                        },
                    }
                }
            }
            ("GET", "/world") => match param(&call.query, "tip").as_deref() {
                None | Some("head") => Reply::ok(clean_json(live.world.head_manifest())),
                Some("current") => Reply::ok(clean_json(&live.view.doc().to_manifest())),
                Some("null") | Some("base") => {
                    Reply::ok(clean_json(&live.world.base().to_manifest()))
                }
                // Any entry, folded along its own path — without moving the
                // window. An unknown tip is a 404, never the head by mistake.
                Some(tip) => match openworldformat::fold_path(
                    live.world.base(),
                    live.world.entries(),
                    Some(tip),
                ) {
                    Ok((doc, _)) => Reply::ok(clean_json(&doc.to_manifest())),
                    Err(e) => Reply::status(404, json!({"error": e.to_string()})),
                },
            },
            ("GET", "/board") => match super::board::page(
                &live.world,
                &live.view,
                param(&call.query, "tip").as_deref(),
                param(&call.query, "vs").as_deref(),
            ) {
                Ok(html) => Reply::html(html),
                Err(e) => Reply::status(404, json!({"error": e})),
            },
            // The log, and where the canvas stands in it (`current`: an
            // entry id, or null at the base) — what the history panel's
            // scrubber and playback move.
            ("GET", "/log") => {
                let mut log = history(&live.world, live.view.history(), live.view.entity_counts());
                if let Value::Object(map) = &mut log {
                    map.insert("current".into(), json!(live.view.tip()));
                }
                Reply::ok(log)
            }
            ("GET", "/runs") => Reply::ok(live.world.runs_report()),
            // How many synthesized events still wait to be emitted, one per
            // frame — a driver waits for zero before it reads, so a slow
            // stretch of frames never makes a check read too early.
            ("GET", "/input") => match &live.synthetic {
                None => Reply::status(
                    404,
                    json!({"error": "no synthetic input (LOCALGPT_SYNTHETIC_INPUT=1)"}),
                ),
                Some(queue) => Reply::ok(json!({"queued": queue.len()})),
            },
            ("GET", "/proposals") => Reply::ok(json!({
                "review": live.review,
                "pending": live.proposal.as_ref().map(|p| p.n),
                "proposals": live.proposals.iter().map(ProposalRecord::to_json).collect::<Vec<_>>(),
            })),
            // A replay holds the canvas: an undo or a redo would commit under
            // it, and the view would apply the delta onto a replayed frame.
            ("POST", "/undo" | "/redo") if live.replay.is_some() => Reply::status(
                409,
                json!({"result": "busy", "why": "a replay is running; edits wait for it"}),
            ),
            ("POST", "/undo" | "/redo" | "/replay") if live.proposal.is_some() => Reply::status(
                409,
                json!({"result": "busy", "pending": live.proposal.as_ref().map(|p| p.n),
                       "why": "an agent's proposal is on the canvas; it decides first"}),
            ),
            ("GET", "/verify") => {
                let problems = live.world.verify();
                Reply::ok(json!({"ok": problems.is_empty(), "problems": problems}))
            }
            ("POST", "/ops") => match serde_json::from_slice::<Value>(&call.body) {
                Err(e) => Reply::status(
                    400,
                    json!({"result": "rejected", "errors": [format!("not JSON: {e}")]}),
                ),
                // With review on, the batch shows on the canvas first and
                // the person decides; the authority sees it on accept.
                Ok(batch) if live.review || live.proposal.is_some() => propose(
                    live,
                    &mut applier,
                    batch,
                    param(&call.query, "author").unwrap_or("agent".into()),
                ),
                Ok(batch) => match live.world.submit_at(
                    param(&call.query, "at").as_deref(),
                    &batch,
                    &param(&call.query, "author").unwrap_or("agent".into()),
                    None,
                ) {
                    Ok(done) => {
                        let on_screen = follow(live, &mut applier, &done);
                        live.status = Some(status_line(
                            &done,
                            &live::changes_of(&done.entry).join(" · "),
                        ));
                        eprintln!(
                            "[live] revision {}{} · {}",
                            done.revision,
                            if done.forked { " (a branch)" } else { "" },
                            live::changes_of(&done.entry).join(" · ")
                        );
                        // The receipt every writer gets, `localgpt world`'s
                        // too, and whether the canvas shows it: not when the
                        // person is looking elsewhere in the history, which
                        // is also what a screenshot would show.
                        Reply::ok(live::receipt(&done, live.world.main_tip(), Some(on_screen)))
                    }
                    Err(refused) => {
                        eprintln!("[live] refused: {}", refused.errors.join(" · "));
                        Reply::status(422, json!({"result": "rejected", "errors": refused.errors}))
                    }
                },
            },
            ("POST", "/bookmark") => {
                let body: Value = serde_json::from_slice(&call.body).unwrap_or(Value::Null);
                let dragging = gesture.as_ref().is_some_and(|g| g.dragging());
                if let Some(busy) = bookmark_held(live, dragging) {
                    let _ = call.reply.send(Reply::status(409, busy));
                    continue;
                }
                match bookmark_change(&body) {
                    Err(e) => Reply::status(400, json!({"result": "rejected", "errors": [e]})),
                    Ok(change) => match change_bookmark(live, &change) {
                        Ok(done) => {
                            live.history_dirty = true;
                            Reply::ok(live::bookmark_receipt(&done))
                        }
                        Err(errors) => {
                            Reply::status(422, json!({"result": "rejected", "errors": errors}))
                        }
                    },
                }
            }
            ("POST", "/undo") => take_back(live, &mut applier, &call, false),
            ("POST", "/redo") => take_back(live, &mut applier, &call, true),
            // What was tried outside the API and did not take — a direct
            // write to the package's files, put back by the committer.
            ("GET", "/refusals") => Reply::ok(json!({
                "refusals": live::refusals(live.world.dir()),
            })),
            ("POST", "/replay") => {
                if !live.world.is_git() {
                    Reply::status(
                        409,
                        json!({"error": "the world isn't a git repository; replay walks its commits"}),
                    )
                } else {
                    let rev = param(&call.query, "rev");
                    let seconds = param(&call.query, "seconds")
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(0.8)
                        .clamp(0.05, 10.0);
                    match live::git_history(live.world.dir(), rev.as_deref()) {
                        Ok(frames) if !frames.is_empty() => {
                            let commits: Vec<String> = frames
                                .iter()
                                .map(|f| format!("{} {} — {}", &f.commit[..7], f.author, f.subject))
                                .collect();
                            // The commits' assets, fetched ahead of the frames
                            // on a thread: git is not asked on the frame.
                            let (tx, rx) = std::sync::mpsc::channel();
                            let dir = live.world.dir().to_path_buf();
                            let commits_to_fetch: Vec<String> =
                                frames.iter().map(|f| f.commit.clone()).collect();
                            std::thread::spawn(move || {
                                let into = dir.join(live::LIVE).join("replay");
                                for commit in commits_to_fetch {
                                    let root = live::assets_at(&dir, &commit, &into)
                                        .map_err(|e| e.to_string());
                                    if tx.send((commit, root)).is_err() {
                                        break;
                                    }
                                }
                            });
                            // A held preview ends; the canvas shows the
                            // replay from here on.
                            let_go(live, &mut applier);
                            live.history_dirty = true;
                            live.replay = Some(Replay {
                                frames,
                                next: 0,
                                timer: Timer::from_seconds(seconds, TimerMode::Repeating),
                                shown: live.world.head_manifest().clone(),
                                roots: std::collections::HashMap::new(),
                                assets: Mutex::new(rx),
                            });
                            Reply::ok(json!({"result": "replaying", "commits": commits}))
                        }
                        Ok(_) => {
                            Reply::status(404, json!({"error": "no commits change manifest.json"}))
                        }
                        Err(e) => Reply::status(400, json!({"error": e.to_string()})),
                    }
                }
            }
            ("GET", "/tips") => Reply::ok(json!({
                "tips": live.view.tips(),
                // Main's tip: what manifest.json holds, and where a batch
                // without "at" lands.
                "head": live.world.main_tip(),
                // What the canvas shows — "at" this to build on it.
                "current": live.view.tip(),
                "revision": live.view.revision(),
            })),
            ("POST", "/goto") => {
                let body: Value = serde_json::from_slice(&call.body).unwrap_or_else(|_| json!({}));
                // A bookmark is asked for by name, in its own member — never
                // where an id goes — and one or the other, not both.
                let bookmark = param(&call.query, "bookmark").or_else(|| {
                    body.get("bookmark")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
                let tip_named = param(&call.query, "tip").is_some() || body.get("tip").is_some();
                let asked = if let Some(name) = bookmark {
                    if tip_named {
                        let _ = call.reply.send(Reply::status(
                            400,
                            json!({"result": "rejected",
                                   "errors": ["name a tip or a bookmark, not both"]}),
                        ));
                        continue;
                    }
                    match live.world.bookmark_at(&name) {
                        Ok(tip) => Some(tip),
                        Err(why) => {
                            let _ = call.reply.send(Reply::status(
                                404,
                                json!({"result": "rejected", "errors": [why]}),
                            ));
                            continue;
                        }
                    }
                } else if let Some(t) = param(&call.query, "tip") {
                    // `?tip=null` is how a query string says the base.
                    (t != "null").then_some(t)
                } else if let Some(t) = body.get("tip") {
                    if t.is_null() {
                        None
                    } else {
                        match t.as_str() {
                            Some(t) => Some(t.to_string()),
                            None => {
                                let _ = call.reply.send(Reply::status(
                                    400,
                                    json!({"result": "rejected",
                                           "errors": ["\"tip\" is an entry id, or null for the base"]}),
                                ));
                                continue;
                            }
                        }
                    }
                } else {
                    let _ = call.reply.send(Reply::status(
                        400,
                        json!({"result": "rejected",
                               "errors": ["name a tip or a bookmark, or send null for the base"]}),
                    ));
                    continue;
                };
                // `"head"` is main's tip, whatever its id is today.
                let asked = match asked.as_deref() {
                    Some("head") => live.world.main_tip(),
                    _ => asked,
                };
                match seek(live, &mut applier, asked.as_deref()) {
                    Ok(changes) => Reply::ok(json!({
                        "result": "sought",
                        "tip": live.view.tip(),
                        "revision": live.view.revision(),
                        "changes": changes,
                    })),
                    Err(e) => Reply::status(404, json!({"result": "rejected", "errors": [e]})),
                }
            }
            ("GET", "/screenshot" | "/selection") => {
                live.deferred.push(call);
                continue;
            }
            ("POST", "/input") => match live.synthetic.as_mut() {
                None => Reply::status(
                    404,
                    json!({"error": "synthetic input is off: start the canvas with LOCALGPT_SYNTHETIC_INPUT=1 (a test's seam, not an agent's)"}),
                ),
                Some(queue) => match serde_json::from_slice::<Value>(&call.body) {
                    Err(e) => Reply::status(400, json!({"error": format!("not JSON: {e}")})),
                    Ok(body) => {
                        let events: Vec<Result<SyntheticEvent, String>> = body
                            .get("events")
                            .and_then(Value::as_array)
                            .map(|events| events.iter().map(parse_synthetic).collect())
                            .unwrap_or_default();
                        match events.into_iter().collect::<Result<Vec<_>, _>>() {
                            Ok(events) if events.is_empty() => Reply::status(
                                400,
                                json!({"error": "send {\"events\": [...]}, one input each"}),
                            ),
                            Ok(events) => {
                                let queued = events.len();
                                queue.extend(events);
                                Reply::ok(json!({"queued": queued, "pending": queue.len()}))
                            }
                            Err(why) => Reply::status(400, json!({"error": why})),
                        }
                    }
                },
            },
            _ => Reply::status(
                404,
                json!({"error": "no such endpoint", "endpoints": endpoints()}),
            ),
        };
        let _ = call.reply.send(reply);
    }

    // The person's word on a proposal, before their own edits.
    let decided: Vec<bool> = decisions.read().map(|d| d.0).collect();
    for accept in decided {
        decide(live, &mut applier, accept);
    }

    // A panel's held edits, shown ahead of the document — before the
    // commits, so a drag let go in the same frame lands as committed.
    // Whether the document the scene shows changed this frame.
    let mut reshow = false;
    for preview in previews.read() {
        reshow |= person_preview(live, &mut applier, &preview.0);
        // Applied to the scene whether or not the held list changed.
        live.pose_dirty = true;
    }

    // A person's edits, committed at the entry on screen.
    let asked: Vec<PersonIntent> = intents.read().cloned().collect();
    for intent in asked {
        person_edit(live, &mut applier, selection.as_deref_mut(), intent);
    }

    // A panel's shot-list edits (a drag to reorder): the same person at
    // the keyboard, committed at the entry on screen like a gesture.
    let asked: Vec<super::shots::ShotOps> = shot_ops.read().cloned().collect();
    for edit in asked {
        live.history_dirty = true;
        let refuse = |live: &mut Live, why: &str| {
            eprintln!("[live] refused: {why}");
            live.status = Some(format!("refused: {why}"));
        };
        if live.replay.is_some() {
            refuse(live, "a replay is running; edits wait for it");
            continue;
        }
        if live.proposal.is_some() {
            refuse(
                live,
                "an agent's proposal is on the canvas: accept or reject it first (Enter / Esc)",
            );
            continue;
        }
        let at = live.view.tip().map(str::to_string);
        if at.is_none() && !live.world.entries().is_empty() {
            refuse(
                live,
                "the base can't take an edit once there is history; step to an entry first",
            );
            continue;
        }
        let batch = json!({"ops": edit.ops, "message": edit.what});
        match live.world.submit_at(at.as_deref(), &batch, &person(), None) {
            Ok(done) => {
                follow(live, &mut applier, &done);
                live.status = Some(status_line(&done, &edit.what));
                eprintln!("[live] {}", live.status.as_deref().unwrap_or_default());
            }
            Err(refused) => refuse(live, &refused.errors.join("; ")),
        }
    }

    // The window's bookmark changes, through the authority as the API's
    // are, and refused in the same states.
    let dragging = gesture.as_ref().is_some_and(|g| g.dragging());
    for BookmarkAsk(change) in bookmark_asks.read() {
        let answer = match bookmark_held(live, dragging) {
            Some(busy) => Err(busy["why"].as_str().unwrap_or_default().to_string()),
            None => change_bookmark(live, change).map_err(|errors| errors.join("; ")),
        };
        live.status = Some(match &answer {
            Ok(done) => bookmark_said(done),
            Err(why) => format!("refused: {why}"),
        });
        live.bookmark_answer = BookmarkAnswer {
            n: live.bookmark_answer.n + 1,
            refused: answer.err(),
        };
        live.history_dirty = true;
    }
    // The rail's requests, through the same seek the API uses. A drag in
    // progress holds an entity where the pointer has it, not where the
    // document says: it is released before the canvas moves through
    // history, so the gesture can't land on the wrong entry.
    let asked: Vec<Option<String>> = seeks.read().map(|s| s.0.clone()).collect();
    for tip in asked {
        if gesture.as_ref().is_some_and(|g| g.dragging()) {
            live.status = Some("refused: release the drag before moving through history".into());
            live.history_dirty = true;
            eprintln!("[live] can't seek: a drag is in progress");
            continue;
        }
        if let Err(e) = seek(live, &mut applier, tip.as_deref()) {
            live.status = Some(format!("refused: {e}"));
            live.history_dirty = true;
            eprintln!("[live] can't seek: {e}");
        }
    }
    if live.thumbs_dirty {
        live.thumbs_dirty = false;
        thumbs_dirty.0 = true;
    }
    if live.history_dirty {
        live.history_dirty = false;
        // Chosen by what holds the canvas: a refusal in the middle of a
        // replay or a proposal sets this too, and must not put the view's
        // document back under it.
        reshow = true;
        snapshot.set_if_neq(publish(live));
        shots_snapshot.set_if_neq(publish_shots(live));
        review.set_if_neq(publish_review(live));
    }

    // A replay steps keyframe to keyframe, then returns to the head.
    if let Some(replay) = live.replay.as_mut()
        && replay.timer.tick(time.delta()).just_finished()
    {
        let target = match replay.frames.get(replay.next) {
            Some(frame) => {
                eprintln!(
                    "[live] replay {}/{} · {} · {}",
                    replay.next + 1,
                    replay.frames.len(),
                    frame.author,
                    frame.subject
                );
                frame.manifest.clone()
            }
            None => live.world.head_manifest().clone(),
        };
        let ops = live::diff_manifests(&replay.shown, &target);
        // The assets as that commit held them — a replay of an older frame
        // must not show today's bytes for a file that changed since. They
        // were fetched ahead; only when playback outruns git does a frame
        // wait for its own.
        let dir = live.world.dir();
        let root = {
            // The guard lives only here: the replay is cleared further down.
            let fetched = replay.assets.lock();
            if let Ok(fetched) = fetched.as_ref() {
                for (commit, root) in fetched.try_iter() {
                    replay.roots.insert(commit, root);
                }
            }
            match replay.frames.get(replay.next) {
                Some(frame) => {
                    while !replay.roots.contains_key(&frame.commit) {
                        match fetched.as_ref().ok().and_then(|rx| rx.recv().ok()) {
                            Some((commit, root)) => {
                                replay.roots.insert(commit, root);
                            }
                            None => break,
                        }
                    }
                    match replay.roots.get(&frame.commit) {
                        Some(Ok(root)) => root.clone(),
                        Some(Err(e)) => {
                            eprintln!(
                                "[live] replay: that commit's assets couldn't be read ({e}); \
                                 showing the working tree's"
                            );
                            dir.to_path_buf()
                        }
                        None => dir.to_path_buf(),
                    }
                }
                None => dir.to_path_buf(),
            }
        };
        if let Some(camera) = camera_in(&ops) {
            live.camera = Some(camera);
        }
        applier.apply_ops(&for_scene(&ops, &root));
        replay.shown = target;
        replay.next += 1;
        live.thumbs_dirty = true;
        if replay.next > replay.frames.len() {
            eprintln!(
                "[live] replay done — back at revision {}",
                live.world.revision()
            );
            live.replay = None;
        }
        // Every frame of it, and the document again once it is over.
        reshow = true;
    }
    if reshow {
        presentation.show(on_screen(live));
        // Whatever changed the document wrote the scene after the clock
        // posed it, or the document moves other entities now.
        live.pose_dirty = true;
    }

    if live.guard.tick(time.delta()).just_finished() {
        // A checkout under the window first: the guard would put the old
        // head back over it. The presentation is shown its document in
        // this frame, not the next; while a drag, a proposal or a replay
        // makes the checkout wait, `follow_git` is true as well, and the
        // document shown is the one the presentation already has. Then a
        // direct write, put back and said so.
        let busy = gesture.as_ref().is_some_and(|g| g.dragging());
        if follow_git(live, &mut applier, busy) {
            presentation.show(on_screen(live));
            live.pose_dirty = true;
        } else if let Some(said) = live.world.guard() {
            eprintln!("[live] {said}");
            live.status = Some(format!("refused: {said}"));
            live.history_dirty = true;
        }
    }

    if let Some(timer) = live.preview.as_mut()
        && timer.tick(time.delta()).just_finished()
    {
        live.preview = None;
        let path = live.world.dir().join(live::LIVE).join("preview.png");
        live.shots.push(path);
    }
}

/// The frame's pose once more, in a frame in which the canvas wrote the
/// scene after the clock posed it: an op stands an entity where it was
/// authored, and another document moves what the old one did not. After
/// `live_world`'s commands are applied, so what it spawned is posed too;
/// before `live_view`, so a picture or a selection read in this frame sees
/// the pose; and before `capture_sampled_shots`, which poses a screenshot's
/// own moment over it. Nothing is sampled again.
fn pose_again(
    mut live: ResMut<Live>,
    mut presentation: ResMut<super::behaviors::LivePresentation>,
    mut scene: Query<super::behaviors::Presented, super::behaviors::Staged>,
) {
    if std::mem::take(&mut live.pose_dirty) {
        presentation.pose(&mut scene);
    }
}

/// Where the scene drew the primary selection last frame: its global
/// transform after modulation and the frame's final propagation. A
/// `GlobalTransform` read in `Update` is not that — the physics schedule
/// propagates transforms itself each fixed step, from the pose the
/// modulation restore left, so in `Update` it is the authored pose on any
/// frame with a step. This is the pose on screen, for a reader without eyes.
#[derive(Resource, Default)]
pub(crate) struct RenderedPrimary(Option<(Entity, Vec3)>);

fn note_rendered(
    selection: Option<Res<InspectorSelection>>,
    globals: Query<&GlobalTransform>,
    mut rendered: ResMut<RenderedPrimary>,
) {
    rendered.0 = selection
        .as_ref()
        .and_then(|s| s.entity)
        .and_then(|e| globals.get(e).ok().map(|g| (e, g.translation())));
}

/// An entity as the scene draws it, for the selection reply: its local and
/// global transform, and whether a modulation or behaviors hold it.
type Drawn = (
    &'static Transform,
    &'static GlobalTransform,
    Option<&'static localgpt_world_bevy::modulation::Modulated>,
    Option<&'static super::behaviors::EntityBehaviors>,
    Option<&'static ChildOf>,
);

/// What a screenshot of a moment asks for (`?time_s=…&camera=…`), read
/// against the document on screen: the time, when one is given, and the
/// camera entity, when one is named ([`referenced`]'s rule: its name, or its
/// id as `#5`, `%235` in the URL). A refusal is the reply, in the read
/// endpoints' `{"error": …}` shape: 400 for an argument that is not a time
/// or a reference, 404 for a camera the document lacks.
///
/// [`referenced`]: localgpt_world_agent::find::referenced
fn screenshot_selection<'a>(
    query: &str,
    manifest: &'a wt::WorldManifest,
) -> Result<(Option<f64>, Option<&'a wt::WorldEntity>), Reply> {
    let refuse = |status, why: String| Reply::status(status, json!({ "error": why }));
    let time_s = match param(query, "time_s") {
        None => None,
        Some(value) => Some(
            value
                .parse::<f64>()
                .map_err(|_| lint::TIME_RULE.to_string())
                .and_then(lint::checked_time)
                .map_err(|why| refuse(400, why))?,
        ),
    };
    let Some(reference) = param(query, "camera") else {
        return Ok((time_s, None));
    };
    if reference.trim().is_empty() {
        return Err(refuse(
            400,
            "camera=<name or id>: an entity's name, or its id as #5, written %235 in a URL; a \
             bare number that is no entity's name is read as an id"
                .into(),
        ));
    }
    // The rule `localgpt world find --camera` reads a camera by.
    let entity = localgpt_world_agent::find::referenced(manifest, &reference).ok_or_else(|| {
        refuse(
            404,
            format!("no entity '{reference}' in the world on screen"),
        )
    })?;
    if wt::cinematography::CameraComponent::of(entity).is_none() {
        return Err(refuse(
            404,
            format!(
                "'{}' (#{}) is not a camera: it has no ext-cinematography camera",
                entity.name, entity.id.0
            ),
        ));
    }
    Ok((time_s, Some(entity)))
}

/// The screenshot a query asks for, ready to take: the document on screen
/// sampled at the time asked (the shared playhead's, when only a camera is
/// named), and the view through that camera at that time — its parents, aim
/// and focus entities sampled with it — or else from where the person's
/// camera stands. With it, the reply's `camera`: `{id, name}`, or null.
fn sampled_screenshot(
    query: &str,
    presentation: &super::behaviors::LivePresentation,
    person: Option<(&Transform, &Projection)>,
    size: UVec2,
    path: PathBuf,
) -> Result<(SampledShot, Value), Reply> {
    let source = presentation.source();
    let (time_s, camera) = screenshot_selection(query, source)?;
    let time_s = time_s.unwrap_or(presentation.clock.at);
    let mut sampler = Sampler::new(source.clone());
    sampler
        .at(time_s)
        .map_err(|e| Reply::status(422, json!({ "error": presentation::explain(source, &e) })))?;
    let (view, projection, size, named) = match camera {
        Some(camera) => {
            let world = sampler.sampled();
            let shot = world
                .entities
                .iter()
                .find(|entity| entity.id == camera.id)
                .and_then(|entity| localgpt_world_bevy::camera::shot_camera_in(entity, world))
                .ok_or_else(|| {
                    Reply::status(
                        404,
                        json!({ "error": format!("'{}' has no view", camera.name) }),
                    )
                })?;
            let aspect = (shot.frame.aspect as f32).max(0.1);
            let height = ((size.x as f32 / aspect).round() as u32).clamp(1, 4 * size.x);
            (
                shot.transform,
                Projection::Perspective(shot.projection),
                UVec2::new(size.x, height),
                json!({ "id": camera.id.0, "name": camera.name }),
            )
        }
        None => {
            let (transform, projection) = person.ok_or_else(|| {
                Reply::status(404, json!({ "error": "no camera to look from: name one" }))
            })?;
            (*transform, projection.clone(), size, Value::Null)
        }
    };
    let shot = SampledShot {
        path,
        sampler,
        time_s,
        view,
        projection,
        size,
        camera: None,
        posed: Vec::new(),
        frames_left: SAMPLED_SHOT_FRAMES,
    };
    Ok((shot, named))
}

/// Frames a sampled screenshot's offscreen camera renders before the picture
/// is taken, as a shot's thumbnail does: a camera made this frame is not
/// always drawn by it.
const SAMPLED_SHOT_FRAMES: u8 = 3;

/// Take the sampled screenshots, one at a time. While one is being taken the
/// scene is posed at its moment, as [`super::behaviors::present_tick`] poses
/// it at the clock's — the same entities, the same behaviors — and an
/// offscreen camera renders the view asked for; the picture is taken on its
/// last frame. The frame after, the clock's poses are already back (the
/// presentation runs first), what the clock no longer moves is put back where
/// the document stands it, and the camera is gone. Nothing is committed, and
/// neither the person's camera, the shot they look through, nor the playhead
/// is touched.
fn capture_sampled_shots(
    mut live: ResMut<Live>,
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    presentation: Res<super::behaviors::LivePresentation>,
    mut scene: Query<super::behaviors::Presented, super::behaviors::Staged>,
) {
    let Some(shot) = live.sampled_shots.front_mut() else {
        return;
    };
    let (camera, image) = shot.camera.get_or_insert_with(|| {
        let image = super::offscreen::create_offscreen_image(&mut images, shot.size.x, shot.size.y);
        let camera = commands
            .spawn((
                Camera3d::default(),
                Camera::default(),
                bevy::camera::RenderTarget::Image(image.clone().into()),
                shot.projection.clone(),
                shot.view,
                Name::new("sampled screenshot"),
            ))
            .id();
        (camera, image)
    });
    let (camera, image) = (*camera, image.clone());
    if shot.frames_left == 0 {
        // Taken. Whatever the clock does not move now (the document may have
        // changed meanwhile) goes back where the document stands it.
        for &entity in &shot.posed {
            if !presentation.draws(entity)
                && let Ok((_, mut transform, Some(tag), _)) = scene.get_mut(entity)
                && let Some(authored) = presentation.sampler().entity(tag.world_id.0)
            {
                transform.set_if_neq(localgpt_world_bevy::transform(&authored.transform));
            }
        }
        commands.entity(camera).despawn();
        live.sampled_shots.pop_front();
        // A thumbnail rendered while the scene stood at the shot's moment
        // is rendered again from the clock's.
        live.thumbs_dirty = true;
        return;
    }
    let posed = &mut shot.posed;
    super::behaviors::pose_scene(&shot.sampler, shot.time_s, &mut scene, |entity| {
        if !posed.contains(&entity) {
            posed.push(entity);
        }
    });
    shot.frames_left -= 1;
    if shot.frames_left == 0 {
        commands
            .spawn(Screenshot::image(image))
            .observe(save_to_disk(shot.path.clone()));
    }
}

/// The view side: the camera, screenshots, the selection.
#[allow(clippy::too_many_arguments)] // a Bevy system; the repo's convention
fn live_view(
    mut live: ResMut<Live>,
    mut commands: Commands,
    mut camera: Query<(&mut Transform, &Projection), With<FlyCam>>,
    cameras: Query<(&Camera, &GlobalTransform), With<FlyCam>>,
    selection: Option<Res<InspectorSelection>>,
    gen_entities: Query<&GenEntity>,
    handles: Option<Res<super::canvas_edit::Handles>>,
    marquee: Option<Res<super::canvas_edit::CanvasMarquee>>,
    offscreen: Option<Res<super::offscreen::OffscreenRenderTarget>>,
    // The scene's own state of the selection — what is drawn, which the
    // document is not while a modulation or a drag holds it — and the
    // modulation clock, for a test driver without eyes.
    drawn: Query<Drawn, Without<FlyCam>>,
    rendered: Res<RenderedPrimary>,
    time: Res<Time>,
    soundtrack: Option<Res<localgpt_world_bevy::modulation::Soundtrack>>,
    presentation: Res<super::behaviors::LivePresentation>,
    windows: Query<&Window, With<PrimaryWindow>>,
    here: super::seed::Here,
) {
    let live = &mut *live;
    if let Some(def) = live.camera.take()
        && let Ok((mut transform, _)) = camera.single_mut()
    {
        *transform = Transform::from_translation(Vec3::from_array(def.position))
            .looking_at(Vec3::from_array(def.look_at), Vec3::Y);
    }

    for call in std::mem::take(&mut live.deferred) {
        let reply = if call.path == "/screenshot" {
            live.shot_count += 1;
            let path = live
                .world
                .dir()
                .join(live::LIVE)
                .join(format!("shot-{}.png", live.shot_count));
            // What the picture shows, which is the view's entry — not the
            // head's, when the person is looking elsewhere in the history.
            let mut body = json!({
                "path": path,
                "revision": live.view.revision(),
                "tip": live.view.tip(),
                "at_head": live.view.tip().map(str::to_string) == live.world.main_tip(),
            });
            let sampled = ["time_s", "camera"]
                .iter()
                .any(|key| param(&call.query, key).is_some());
            let taken = if sampled {
                // As large as the person's view: the window, else the
                // image the canvas renders into.
                let size = windows
                    .single()
                    .ok()
                    .map(Window::physical_size)
                    .or_else(|| offscreen.as_ref().map(|o| UVec2::new(o.width, o.height)))
                    .filter(|size| size.x > 0 && size.y > 0)
                    .unwrap_or(UVec2::new(1280, 720))
                    .min(UVec2::splat(4096));
                sampled_screenshot(
                    &call.query,
                    &presentation,
                    camera.single().ok(),
                    size,
                    path.clone(),
                )
                .map(|(shot, named)| {
                    body["time_s"] = json!(shot.time_s);
                    body["camera"] = named;
                    live.sampled_shots.push_back(shot);
                })
            } else {
                live.shots.push(path.clone());
                Ok(())
            };
            match taken {
                Ok(()) => {
                    let _ = std::fs::remove_file(&path);
                    // Held until the picture is written: by then the moment
                    // it shows has been put back.
                    Reply {
                        status: 200,
                        body,
                        content_type: "application/json",
                        wait_for: Some(path),
                    }
                }
                Err(refusal) => {
                    live.shot_count -= 1;
                    refusal
                }
            }
        } else {
            // The entity as the person sees it: on a branch, the head may
            // not have it at all.
            let picked = selection
                .as_ref()
                .and_then(|s| s.entity)
                .and_then(|e| gen_entities.get(e).ok())
                .and_then(|g| live.view.doc().get(g.world_id.0).cloned());
            // The rest of a multi-selection, by id, and where the handles
            // are in the window.
            let others: Vec<u64> = selection
                .as_ref()
                .map(|s| {
                    s.others
                        .iter()
                        .filter_map(|e| gen_entities.get(*e).ok().map(|g| g.world_id.0))
                        .collect()
                })
                .unwrap_or_default();
            Reply::ok(json!({
                "selected": picked,
                "others": others,
                "handles": handle_points(handles.as_deref(), &cameras),
                // A selection box being drawn: [x0, y0, x1, y1] in window points.
                "box": marquee.as_ref().and_then(|m| m.rect()),
                // Where the person stands and which way they look: what
                // "the one on the left" means to them (`localgpt world find`).
                "view": cameras.single().ok().map(|(_, global)| json!({
                    "position": global.translation().to_array(),
                    "forward": global.forward().as_vec3().to_array(),
                    // In a seed world: on foot or not, on what, and how
                    // loud each sound heard all around is there.
                    "place": here.report(),
                })),
                // The primary as the scene draws it.
                "scene": selection
                    .as_ref()
                    .and_then(|s| s.entity)
                    .and_then(|e| drawn.get(e).ok().map(|d| (e, d)))
                    .map(|(e, (transform, global, modulated, behaviors, parent))| json!({
                        "translation": transform.translation.to_array(),
                        // As of this system: on a frame with a physics step,
                        // the authored pose — see `RenderedPrimary`.
                        "global": global.translation().to_array(),
                        // As drawn last frame: modulation included.
                        "rendered": rendered.0.filter(|(re, _)| *re == e).map(|(_, v)| v.to_array()),
                        "modulations": modulated.map(|m| m.defs().count()),
                        "behaviors": behaviors.map(|b| b.behaviors.len()),
                        "parented": parent.is_some(),
                    })),
                "clock": json!({
                    "elapsed": time.elapsed_secs(),
                    "soundtrack_position": soundtrack.as_ref().and_then(|s| s.position),
                    "soundtrack_def": soundtrack.as_ref().is_some_and(|s| s.def.is_some()),
                }),
            }))
        };
        let _ = call.reply.send(reply);
    }

    // A plain picture is of the present: it waits while a screenshot of a
    // moment holds the scene at another one, and is taken the frame after
    // the last of those is done. Taken in this frame, no moment's posing
    // begins in it (the queue is empty).
    if !live.sampled_shots.is_empty() {
        return;
    }
    for path in std::mem::take(&mut live.shots) {
        // The window's surface — or the image the canvas renders into
        // when it has one (headless, or `LOCALGPT_OFFSCREEN_SHOTS=1`).
        let shot = offscreen
            .as_ref()
            .map_or_else(Screenshot::primary_window, |o| o.screenshot());
        commands.spawn(shot).observe(save_to_disk(path));
    }
}

/// The history as the API reports it, each entry with its entity count
/// (`null` where its fold stops), as `localgpt world log --json` gives it.
fn history(
    world: &LiveWorld,
    ids: &localgpt_world_editor::History,
    counts: &[Option<usize>],
) -> Value {
    let entries: Vec<Value> = world
        .entries()
        .iter()
        .enumerate()
        .map(|(n, entry)| {
            let intent = entry.ops.iter().find_map(|op| match op {
                localgpt_world_sync::SessionOp::Tool(t) if t.tool == "live" => Some(t.args.clone()),
                _ => None,
            });
            let id = ids.id_at(n);
            json!({
                // The id a tip names — the log's own when it carries one, the
                // synthesized `line-<n>` when file order is the chain.
                "id": id,
                // What it builds on; null for the base. Branches are entries
                // whose parent already has a child.
                "parent": id.and_then(|id| ids.parent_of(id)),
                "revision": entry.revision,
                "author": entry.author.name,
                // The message at the top level, as the guide says; the
                // intent keeps it too, with `via`.
                "message": intent.as_ref().and_then(|i| i.get("message").cloned()).unwrap_or(Value::Null),
                "intent": intent,
                "changes": live::changes_of(entry),
                "entities": counts.get(n).copied().flatten(),
            })
        })
        .collect();
    json!({
        "revision": world.revision(),
        "head": world.main_tip(),
        // Every ref but main, name to entry id: a version a person named.
        "bookmarks": world.bookmarks(),
        "entries": entries,
    })
}

/// Ops as the scene needs them: asset paths made absolute, since the
/// scene loads files and the world names them relative to `assets/`.
fn for_scene(ops: &[wt::EditOp], dir: &Path) -> Vec<wt::EditOp> {
    ops.iter()
        .map(|op| match op {
            wt::EditOp::SpawnEntity { entity } => wt::EditOp::SpawnEntity {
                entity: for_scene_entity(entity, dir),
            },
            wt::EditOp::ModifyEntity { id, patch } => {
                let mut patch = patch.clone();
                if let Some(Some(material)) = patch.material.as_mut() {
                    absolute_textures(material, dir);
                }
                if let Some(Some(mesh)) = patch.mesh_asset.as_mut() {
                    mesh.path = absolute(&mesh.path, dir);
                }
                wt::EditOp::ModifyEntity { id: *id, patch }
            }
            wt::EditOp::Batch { ops } => wt::EditOp::Batch {
                ops: for_scene(ops, dir),
            },
            other => other.clone(),
        })
        .collect()
}

fn for_scene_entity(entity: &wt::WorldEntity, dir: &Path) -> wt::WorldEntity {
    let mut entity = entity.clone();
    if let Some(material) = entity.material.as_mut() {
        absolute_textures(material, dir);
    }
    if let Some(mesh) = entity.mesh_asset.as_mut() {
        mesh.path = absolute(&mesh.path, dir);
    }
    entity
}

fn absolute_textures(material: &mut wt::MaterialDef, dir: &Path) {
    for slot in [
        &mut material.base_color_texture,
        &mut material.metallic_roughness_texture,
        &mut material.normal_map_texture,
        &mut material.emissive_texture,
    ] {
        if let Some(path) = slot.as_mut() {
            *path = absolute(path, dir);
        }
    }
}

fn absolute(path: &str, dir: &Path) -> String {
    if Path::new(path).is_absolute() {
        path.to_string()
    } else {
        dir.join(live::ASSETS)
            .join(path)
            .to_string_lossy()
            .into_owned()
    }
}

/// A query parameter's value (no percent-decoding beyond `+`; enough here).
fn param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| percent_decode(&v.replace('+', " ")))
    })
}

/// `%3A` → `:` and the like, so an entry id survives a client that encodes
/// its query string. A malformed escape is kept as written.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = s
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The API thread: accept, check the token, hand the call to the app,
/// write its answer.
fn serve(listener: TcpListener, token: String, calls: Sender<Call>) {
    for stream in listener.incoming().flatten() {
        let (token, calls) = (token.clone(), calls.clone());
        std::thread::spawn(move || {
            let _ = answer(stream, &token, &calls);
        });
    }
}

fn answer(mut stream: TcpStream, token: &str, calls: &Sender<Call>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query) = target
        .split_once('?')
        .map(|(p, q)| (p.to_string(), q.to_string()))
        .unwrap_or((target.clone(), String::new()));
    let (mut length, mut auth) = (0usize, String::new());
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            match key.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => auth = value.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length.min(16 << 20)];
    reader.read_exact(&mut body)?;

    let reply = if !authorized(&method, &path, &query, &auth, token) {
        Reply::status(
            401,
            json!({"error": "send the token in .live/endpoint.json as `Authorization: Bearer <token>`"}),
        )
    } else {
        let (tx, rx) = channel();
        let _ = calls.send(Call {
            method,
            path,
            query,
            body,
            reply: tx,
        });
        rx.recv_timeout(Duration::from_secs(30))
            .unwrap_or(Reply::status(
                504,
                json!({"error": "the app didn't answer"}),
            ))
    };
    if let Some(file) = &reply.wait_for {
        wait_for_file(file, Duration::from_secs(10));
    }
    let (content_type, text) = if reply.content_type == "application/json" {
        (
            reply.content_type,
            serde_json::to_string_pretty(&reply.body).unwrap_or_default() + "\n",
        )
    } else {
        (
            reply.content_type,
            reply.body.as_str().unwrap_or_default().to_string(),
        )
    };
    let reason = match reply.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        _ => "Gateway Timeout",
    };
    write!(
        stream,
        "HTTP/1.1 {} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        reply.status,
        text.len()
    )
}

/// The token as a bearer header — or, for a browser opening a board page,
/// which can send no header, in the query: there and nowhere else, since a
/// query is logged and kept in a browser's history.
fn authorized(method: &str, path: &str, query: &str, auth: &str, token: &str) -> bool {
    let board = method == "GET" && path == "/board";
    auth == format!("Bearer {token}") || (board && param(query, "token").as_deref() == Some(token))
}

/// Wait until a file exists and has stopped growing.
fn wait_for_file(path: &Path, limit: Duration) {
    let start = std::time::Instant::now();
    let mut last = None;
    while start.elapsed() < limit {
        let size = std::fs::metadata(path).map(|m| m.len()).ok();
        if size.is_some_and(|s| s > 0) && size == last {
            return;
        }
        last = size;
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transform(rotation: [f32; 3]) -> wt::WorldTransform {
        wt::WorldTransform {
            position: [1.0, 0.5, -2.0],
            rotation_degrees: rotation,
            ..Default::default()
        }
    }

    #[test]
    fn reparenting_keeps_a_thing_where_it_stands_unless_it_keeps_its_offset() {
        let manifest: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "harbour"},
            "entities": [
                {"id": 1, "name": "jetty", "transform": {"position": [4.0, 0.0, -3.0],
                 "rotation_degrees": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0]}},
                {"id": 2, "name": "lantern", "parent": 1, "transform": {"position": [1.0, 0.5, 0.0]}},
                {"id": 3, "name": "posts", "transform": {"position": [0.0, 0.0, 0.0]}}
            ],
            "next_entity_id": 4
        }))
        .unwrap();
        let doc = openworldformat::WorldDoc::from_manifest(&manifest).unwrap();
        let named = |id: u64, name: &str| Named {
            id,
            name: name.into(),
        };
        let lantern = [named(2, "lantern")];

        // Out from under the turned, doubled jetty: where it stood, with
        // the jetty's turn and size now its own.
        let ops = reparent_ops(&doc, &lantern, None, false).unwrap().unwrap();
        let patch = &ops[0]["ModifyEntity"]["patch"];
        assert_eq!(patch["parent"], Value::Null);
        assert_eq!(patch["transform"]["position"], json!([4.0, 1.0, -5.0]));
        assert_eq!(
            patch["transform"]["rotation_degrees"],
            json!([0.0, 90.0, 0.0])
        );
        assert_eq!(patch["transform"]["scale"], json!([2.0, 2.0, 2.0]));

        // Keeping its offset, only the parent changes.
        let ops = reparent_ops(&doc, &lantern, Some(&named(3, "posts")), true)
            .unwrap()
            .unwrap();
        assert_eq!(
            ops,
            json!([{"ModifyEntity": {"id": 2, "patch": {"parent": 3}}}])
        );

        // Already there, nothing to do; a parent that isn't, refused.
        assert!(
            reparent_ops(&doc, &lantern, Some(&named(1, "jetty")), false)
                .unwrap()
                .is_none()
        );
        assert!(reparent_ops(&doc, &lantern, Some(&named(9, "pier")), false).is_err());
    }

    #[test]
    fn a_gesture_patches_only_what_it_changed() {
        let t = transform([0.0, 170.0, 0.0]);
        let yaw = |degrees: f32| Quat::from_rotation_y(degrees.to_radians());
        let same = [1.0; 3];
        // A drag that came back to where it began changes nothing.
        assert!(gesture_patch(&t, Some([1.00001, 0.5, -2.0]), Quat::IDENTITY, same).is_empty());
        let moved = gesture_patch(&t, Some([2.12345, 0.5, -2.0]), Quat::IDENTITY, same);
        assert_eq!(moved.get("position"), Some(&json!([2.123, 0.5, -2.0])));
        assert_eq!(moved.len(), 1);
        // Turning past 180 wraps, keeping the angles' form.
        let turn = gesture_patch(&t, None, yaw(15.0), same);
        assert_eq!(
            turn.get("rotation_degrees"),
            Some(&json!([0.0, -175.0, 0.0]))
        );
        // A full circle is no turn.
        assert!(gesture_patch(&t, None, yaw(360.0), same).is_empty());
        // A turn about X on an untilted body tilts it, and the yaw stays.
        let tilt = gesture_patch(
            &transform([0.0, 30.0, 0.0]),
            None,
            Quat::from_rotation_x(20f32.to_radians()),
            same,
        );
        assert_eq!(
            tilt.get("rotation_degrees"),
            Some(&json!([20.0, 30.0, 0.0]))
        );
        let scaled = gesture_patch(&t, None, Quat::IDENTITY, [1.21; 3]);
        assert_eq!(scaled.get("scale"), Some(&json!([1.21, 1.21, 1.21])));
        // A stretch along one of the entity's own axes leaves the others.
        let stretched = gesture_patch(&t, None, Quat::IDENTITY, [2.0, 1.0, 1.0]);
        assert_eq!(stretched.get("scale"), Some(&json!([2.0, 1.0, 1.0])));
        assert_eq!(gesture_verbs(&moved), "move");
        let mut both = moved.clone();
        both.extend(turn);
        assert_eq!(gesture_verbs(&both), "move and turn");
    }

    #[test]
    fn a_tilted_turn_is_the_rotation_the_canvas_previewed() {
        let tilted = [20.0, 30.0, -10.0];
        let angles = turned(tilted, Quat::from_rotation_y(45f32.to_radians()));
        let rad = |a: [f32; 3]| a.map(f32::to_radians);
        let [x, y, z] = rad(angles);
        let [a, b, c] = rad(tilted);
        let got = Quat::from_euler(EulerRot::XYZ, x, y, z);
        let want =
            Quat::from_rotation_y(45f32.to_radians()) * Quat::from_euler(EulerRot::XYZ, a, b, c);
        assert!(got.angle_between(want) < 1e-3, "{angles:?}");
    }

    #[test]
    fn a_copy_takes_the_next_free_name() {
        let taken = ["lighthouse", "lighthouse 2"];
        let free = |n: &str| taken.contains(&n);
        assert_eq!(copy_name("lighthouse", free), "lighthouse 3");
        assert_eq!(copy_name("lighthouse 2", free), "lighthouse 3");
        assert_eq!(copy_name("jetty", |_| false), "jetty 2");
        assert_eq!(copy_name("pier 9b", |_| false), "pier 9b 2");
    }

    #[test]
    fn the_token_rides_a_query_only_to_a_board_page() {
        let token = "0123456789abcdef0123456789abcdef";
        let bearer = format!("Bearer {token}");
        assert!(authorized("POST", "/ops", "", &bearer, token));
        assert!(authorized(
            "GET",
            "/board",
            &format!("token={token}&tip=head"),
            "",
            token
        ));
        assert!(!authorized(
            "POST",
            "/ops",
            &format!("token={token}"),
            "",
            token
        ));
        assert!(!authorized(
            "GET",
            "/world",
            &format!("token={token}"),
            "",
            token
        ));
        assert!(!authorized("GET", "/board", "token=nope", "", token));
    }

    #[test]
    fn the_endpoint_is_its_owners_alone() {
        let dir = std::env::temp_dir().join(format!("lg-endpoint-{}", std::process::id()));
        let path = dir.join(".live").join("endpoint.json");
        // A file left by a crash, wider than it should be.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "old").unwrap();
        write_endpoint(&path, r#"{"token": "t"}"#).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"token": "t"}"#);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_screenshot_selection_resolves_a_moving_camera_and_target_at_one_time() {
        let manifest: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "selection"},
            "entities": [
                {"id": 1, "name": "actor", "ext-cinematography": {"track": {"channels": {
                    "translation": [{"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]
                }}}},
                {"id": 2, "name": "dolly", "ext-cinematography": {
                    "camera": {"aim_entity": 1, "focus_entity": 1},
                    "track": {"channels": {"translation": [
                        {"time_s": 0, "value": [-2, 2, 6]}, {"time_s": 4, "value": [2, 2, 6]}
                    ]}}
                }}
            ]
        }))
        .unwrap();
        use super::super::behaviors::LivePresentation;
        use wt::cinematography::{CameraComponent, focus_distance_of};

        let mut presentation = LivePresentation::new(manifest.clone());
        let person = Transform::from_xyz(9.0, 9.0, 9.0);
        let lens = Projection::default();
        let size = UVec2::new(1280, 720);
        let take = |presentation: &LivePresentation, query: &str| {
            sampled_screenshot(
                query,
                presentation,
                Some((&person, &lens)),
                size,
                PathBuf::from("shot.png"),
            )
        };

        let Ok((shot, named)) = take(&presentation, "time_s=2&camera=dolly") else {
            panic!("a dolly at two seconds")
        };
        assert_eq!(shot.time_s, 2.0);
        assert_eq!(named, json!({"id": 2, "name": "dolly"}));
        // Halfway along its keys the dolly is at x = -2 + 4 × 2/4 = 0, and
        // the actor it aims at at x = 4 × 2/4 = 2: the look runs between.
        let at = shot.view.translation;
        assert!((at - Vec3::new(0.0, 2.0, 6.0)).length() < 1e-6, "{at}");
        let towards = (Vec3::new(2.0, 0.0, 0.0) - at).normalize();
        assert!(shot.view.forward().dot(towards) > 1.0 - 1e-6);
        // The picture has the camera's frame, as wide as the person's view.
        let world = shot.sampler.sampled();
        let dolly = &world.entities[1];
        let camera = CameraComponent::of(dolly).unwrap();
        let looked = localgpt_world_bevy::camera::shot_camera_in(dolly, world).unwrap();
        // Level: its right stays on the ground.
        assert!(shot.view.right().y.abs() < 1e-6, "{:?}", shot.view.right());
        let aspect = looked.frame.aspect as f32;
        assert_eq!(
            shot.size,
            UVec2::new(1280, (1280.0 / aspect).round() as u32)
        );
        // Focus at the same moment: √(2² + 2² + 6²).
        let focus = focus_distance_of(dolly, &camera, world).unwrap();
        assert!(
            (focus - (4.0_f64 + 4.0 + 36.0).sqrt()).abs() < 1e-6,
            "{focus}"
        );
        // And the scene is posed for it at that moment: the actor at x = 2.
        let shown = shot.sampler.shown(&std::collections::HashMap::new());
        let pose = localgpt_world_bevy::transform(shown.transform(1).unwrap());
        assert!((pose.translation - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-6);

        // A camera alone is looked through at the playhead's time; a time
        // alone is taken from where the person stands. The playhead at 3 s
        // puts the dolly at x = -2 + 4 × 3/4 = 1.
        presentation.clock.at = 3.0;
        presentation.sample();
        let Ok((shot, named)) = take(&presentation, "camera=%232") else {
            panic!("the dolly by id")
        };
        assert_eq!(shot.time_s, 3.0);
        let at = shot.view.translation;
        assert!((at - Vec3::new(1.0, 2.0, 6.0)).length() < 1e-6, "{at}");
        assert_eq!(named["id"], 2);
        // By the rule `world find --camera` reads a camera by: a bare id,
        // and a name in another case.
        for query in ["camera=2", "camera=DOLLY"] {
            let Ok((_, named)) = take(&presentation, query) else {
                panic!("{query}: the dolly")
            };
            assert_eq!(named, json!({"id": 2, "name": "dolly"}), "{query}");
        }
        let Ok((shot, named)) = take(&presentation, "time_s=1.5") else {
            panic!("the person's view at 1.5 s")
        };
        assert_eq!((shot.time_s, named), (1.5, Value::Null));
        assert_eq!((shot.view, shot.size), (person, size));

        // What cannot be taken is refused, the status saying why.
        for (query, status) in [
            ("time_s=-1", 400),
            ("time_s=NaN", 400),
            ("time_s=soon", 400),
            ("camera=", 400),
            ("camera=ghost", 404),
            ("camera=%2399", 404),
            ("camera=actor", 404),
        ] {
            match take(&presentation, query) {
                Ok(_) => panic!("{query} was taken"),
                Err(reply) => {
                    assert_eq!(reply.status, status, "{query}: {}", reply.body);
                    assert!(reply.body["error"].is_string(), "{query}: {}", reply.body);
                }
            }
        }
        // A track that does not read: 422, naming the entity and the field.
        let mut broken = manifest;
        broken.entities[0].extra.insert(
            wt::cinematography::EXTENSION_NAME.into(),
            json!({"track": {"channels": {"translation": [
                {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 0, "value": [1, 0, 0]}]}}}),
        );
        match take(&LivePresentation::new(broken), "time_s=1") {
            Ok(_) => panic!("a broken track was sampled"),
            Err(reply) => {
                assert_eq!(reply.status, 422);
                let why = reply.body["error"].as_str().unwrap();
                assert!(
                    why.starts_with("entity \"actor\" (#1): /ext-cinematography/track/"),
                    "{why}"
                );
            }
        }
    }

    /// A live canvas with no window: the authority over a package in a
    /// temporary folder, the scene the ops applier builds, the clock's tick
    /// and the canvas's systems in `setup_live`'s order — without the API's
    /// thread, the panels or a renderer. Each frame is 50 ms.
    struct Canvas {
        app: App,
        calls: Sender<Call>,
        _dir: tempfile::TempDir,
    }

    impl Canvas {
        /// A package of `entities`, review on or off, the clock held at `at`.
        fn open(entities: Value, review: bool, at: f64) -> Self {
            Self::open_with(entities, review, at, false)
        }

        /// As [`Self::open`], the package a git repository when `git`.
        fn open_with(entities: Value, review: bool, at: f64, git: bool) -> Self {
            use super::super::{behaviors, plugin, registry, shots};
            let dir = tempfile::tempdir().unwrap();
            let manifest = json!({"version": 3, "meta": {"name": "canvas"}, "entities": entities});
            std::fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
            if git {
                LiveWorld::open(dir.path()).unwrap();
                live::init_git(dir.path()).unwrap();
            }
            let world = LiveWorld::open(dir.path()).unwrap();
            let (calls, rx) = channel();
            let (live, mut presentation) = canvas(world, rx, review).unwrap();
            presentation.clock = behaviors::PresentationClock {
                at,
                playing: false,
                kept: true,
            };
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                bevy::asset::AssetPlugin {
                    file_path: "/".to_string(),
                    ..default()
                },
                bevy::image::ImagePlugin::default(),
            ))
            .init_asset::<StandardMaterial>()
            .init_asset::<Mesh>()
            .init_asset::<bevy::world_serialization::WorldAsset>()
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                Duration::from_millis(50),
            ))
            .init_resource::<registry::NameRegistry>()
            .init_resource::<registry::NextEntityId>()
            .init_resource::<behaviors::BehaviorState>()
            .init_resource::<plugin::PendingGltfLoads>()
            .init_resource::<plugin::PendingWorldSetup>()
            .init_resource::<LiveHistory>()
            .init_resource::<LiveReview>()
            .init_resource::<RenderedPrimary>()
            .init_resource::<shots::LiveShots>()
            .init_resource::<shots::ThumbsDirty>()
            .add_message::<SeekTo>()
            .add_message::<BookmarkAsk>()
            .add_message::<PersonIntent>()
            .add_message::<PersonPreview>()
            .add_message::<shots::ShotOps>()
            .add_message::<ReviewDecision>()
            .insert_resource(live)
            .insert_resource(presentation)
            .add_systems(Startup, super::super::audio::init_audio_engine)
            .add_systems(
                Update,
                behaviors::present_tick
                    .in_set(behaviors::Present)
                    .before(live_world),
            )
            .add_systems(
                Update,
                (live_world, pose_again, live_view, capture_sampled_shots).chain(),
            );
            // The scene is built from the head on the first frame.
            app.update();
            Self {
                app,
                calls,
                _dir: dir,
            }
        }

        fn frame(&mut self) {
            self.app.update();
        }

        /// A call to the canvas's API, as the agent's process makes it: it
        /// is answered on the frame that takes it.
        fn call(&mut self, method: &str, path: &str, query: &str, body: Value) -> (u16, Value) {
            let answer = self.send(method, path, query, body);
            self.frame();
            let reply = answer.recv_timeout(Duration::from_secs(5)).unwrap();
            (reply.status, reply.body)
        }

        /// A call sent, for the next frame to take.
        fn send(&mut self, method: &str, path: &str, query: &str, body: Value) -> Receiver<Reply> {
            let (reply, answer) = channel();
            self.calls
                .send(Call {
                    method: method.into(),
                    path: path.into(),
                    query: query.into(),
                    body: body.to_string().into_bytes(),
                    reply,
                })
                .unwrap();
            answer
        }

        /// How many plain pictures (of the window) have been asked of the
        /// renderer so far.
        fn plain_pictures(&mut self) -> usize {
            let mut pictures = self.app.world_mut().query::<&Screenshot>();
            pictures
                .iter(self.app.world())
                .filter(|shot| matches!(shot.0, bevy::camera::RenderTarget::Window(_)))
                .count()
        }

        fn live(&mut self) -> Mut<'_, Live> {
            self.app.world_mut().resource_mut::<Live>()
        }

        /// Where the scene draws the entity with this world id.
        fn drawn(&self, id: u64) -> Vec3 {
            let registry = self
                .app
                .world()
                .resource::<super::super::registry::NameRegistry>();
            let entity = registry
                .get_entity_by_id(&wt::EntityId(id))
                .unwrap_or_else(|| panic!("no #{id} in the scene"));
            self.app
                .world()
                .get::<Transform>(entity)
                .unwrap()
                .translation
        }

        /// Where the scene draws the entity of this name.
        fn named(&self, name: &str) -> Vec3 {
            let registry = self
                .app
                .world()
                .resource::<super::super::registry::NameRegistry>();
            let entity = registry
                .get_entity(name)
                .unwrap_or_else(|| panic!("no {name} in the scene"));
            self.app
                .world()
                .get::<Transform>(entity)
                .unwrap()
                .translation
        }
    }

    fn near_v(got: Vec3, expected: [f32; 3]) {
        assert!(
            got.distance(Vec3::from_array(expected)) < 1e-4,
            "{got} is not {expected:?}"
        );
    }

    /// A prop that bobs a metre at an eighth of a hertz: the crest at 2 s.
    fn bobbing(id: u64, name: &str, at: [f32; 3]) -> Value {
        json!({"id": id, "name": name, "transform": {"position": at},
               "behaviors": [{"Bob": {"amplitude": 1, "frequency": 0.125}}]})
    }

    fn patched(id: u64, name: &str, patch: Value) -> Patched {
        Patched {
            id,
            name: name.into(),
            patch,
        }
    }

    #[test]
    fn a_proposed_move_of_a_bobbing_prop_is_drawn_where_it_is_proposed() {
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), true, 2.0);
        canvas.frame();
        near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 1, "patch": {"transform": {"position": [5, 0, 0]}}}}]),
        );
        assert_eq!(status, 202, "{body}");
        for _ in 0..4 {
            canvas.frame();
            near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        }
        // Rejected: the document's place again, still bobbing.
        canvas.app.world_mut().write_message(ReviewDecision(false));
        canvas.frame();
        canvas.frame();
        near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_proposed_moon_circles_the_proposed_planet_before_either_is_accepted() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "sun"}]), true, 1.0);
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([
                {"SpawnEntity": {"entity": {"name": "planet", "transform": {"position": [4, 0, 0]}}}},
                {"SpawnEntity": {"entity": {"name": "moon", "behaviors": [
                    {"Orbit": {"center": "planet", "radius": 1, "speed": 90}}]}}}
            ]),
        );
        assert_eq!(status, 202, "{body}");
        canvas.frame();
        canvas.frame();
        // A quarter turn about +Y from +X: a metre toward −Z of the planet.
        near_v(canvas.named("moon"), [4.0, 0.0, -1.0]);
    }

    #[test]
    fn a_held_preview_of_a_bobbing_prop_holds_and_a_commit_meanwhile_shows() {
        let mut canvas = Canvas::open(
            json!([
                bobbing(1, "prop", [0.0; 3]),
                bobbing(2, "lamp", [0.0, 0.0, 3.0])
            ]),
            false,
            2.0,
        );
        canvas.frame();
        let held = vec![patched(
            1,
            "prop",
            json!({"transform": {"position": [5, 0, 0]}}),
        )];
        canvas
            .app
            .world_mut()
            .write_message(PersonPreview(held.clone()));
        // From the frame the message lands on, the clock draws it, bob and
        // all, with no message more.
        for _ in 0..5 {
            canvas.frame();
            near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        }
        // An agent commits while the drag is held: the lamp moves, and the
        // prop stays in the hand.
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "author=agent",
            json!([{"ModifyEntity": {"id": 2, "patch": {"transform": {"position": [0, 0, 7]}}}}]),
        );
        assert_eq!(status, 200, "{body}");
        canvas.frame();
        near_v(canvas.drawn(2), [0.0, 1.0, 7.0]);
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        // The drag lets go as a commit: the document holds it now.
        canvas.app.world_mut().write_message(PersonIntent::Patch {
            edits: held,
            what: "move prop".into(),
        });
        canvas.frame();
        canvas.frame();
        assert!(canvas.live().held.is_empty());
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        let committed = canvas.live().view.doc().get(1).unwrap().transform.position;
        assert_eq!(committed, [5.0, 0.0, 0.0]);
    }

    /// A seed world on the canvas, from its panel: made, a house moved by
    /// hand, made again with fewer houses, and undone.
    #[test]
    fn a_seed_world_is_made_again_around_a_hands_changes() {
        use super::super::audio::{AmbienceHolder, AudioEngine};
        use super::super::seed::Seed;
        use generate::SeedAsk;
        const ROW: &str = "{\"name\":\"Row\",\"land\":\"flat\",\"air\":\"rain\"}\n---\n\
            let houses=4;\n\
            function house(x){let y=ground(x,0);color(\"#d8c9a8\");box(x,y,0,4,3,4)}\n\
            for(let i=0;i<houses;i++)house(i*10-15);\n\
            start(0,30)";
        let mut canvas = Canvas::open(json!([]), false, 0.0);
        canvas
            .app
            .init_resource::<Seed>()
            .add_systems(Update, super::super::seed::follow_history.after(live_world));
        let ask = |canvas: &mut Canvas, ask: SeedAsk, what: &str| {
            let what = what.to_string();
            let intent = PersonIntent::Seed { ask, what };
            canvas.app.world_mut().write_message(intent);
            canvas.frame();
            // The place is built beside the scene, on a thread of its own.
            for _ in 0..500 {
                std::thread::sleep(Duration::from_millis(10));
                canvas.frame();
                let seed = canvas.app.world().resource::<Seed>();
                if !seed.view().building {
                    break;
                }
            }
        };
        let view = |canvas: &Canvas| canvas.app.world().resource::<Seed>().view().clone();
        let at = |canvas: &Canvas, name: &str| {
            let doc = canvas.app.world().resource::<Live>().view.doc();
            let found = doc.entities().find(|e| e.name.as_str() == name);
            found.map(|e| (e.id.0, e.transform.position))
        };

        let made = SeedAsk {
            what: Some(ROW.into()),
            number: Some(7),
            ..Default::default()
        };
        ask(&mut canvas, made, "a row of houses");
        let here = view(&canvas).here.expect("it stands");
        assert_eq!((here.name.as_str(), here.number), ("Row", 7));
        assert_eq!(here.settings, [("houses".to_string(), 4.0)]);
        assert_eq!(canvas.live().world.entries().len(), 1, "one entry");
        let (fourth, _) = at(&canvas, "row/house-4").unwrap();
        let (second, _) = at(&canvas, "row/house-2").unwrap();
        // Its sounds heard all around are held by their entities.
        let world = canvas.app.world_mut();
        let holders = world.query::<&AmbienceHolder>().iter(world).count();
        assert!(holders >= 2, "{holders} of wind and rain");
        assert!(world.contains_resource::<AudioEngine>());

        // Two houses moved by a hand.
        for (id, name) in [(second, "row/house-2"), (fourth, "row/house-4")] {
            let edits = vec![patched(
                id,
                name,
                json!({"transform": {"position": [3, 1, 9]}}),
            )];
            let what = format!("move {name}");
            let moved = PersonIntent::Patch { edits, what };
            canvas.app.world_mut().write_message(moved);
            canvas.frame();
        }
        // Three houses: the third is as it was, the second where the hand
        // put it, and the fourth, which no longer has a place in the plan,
        // stands on and is named.
        let three = SeedAsk {
            set: vec![("houses".into(), "3".into())],
            ..Default::default()
        };
        ask(&mut canvas, three, "houses = 3");
        let here = view(&canvas).here.unwrap();
        assert_eq!(here.settings, [("houses".to_string(), 3.0)]);
        assert_eq!(here.kept, ["row/house-4"]);
        assert_eq!(at(&canvas, "row/house-2"), Some((second, [3.0, 1.0, 9.0])));
        assert_eq!(at(&canvas, "row/house-4"), Some((fourth, [3.0, 1.0, 9.0])));
        assert!(at(&canvas, "row/house-3").is_some());
        // Untouched, a house the plan drops goes.
        let two = SeedAsk {
            set: vec![("houses".into(), "2".into())],
            ..Default::default()
        };
        ask(&mut canvas, two, "houses = 2");
        assert_eq!(at(&canvas, "row/house-3"), None);
        assert_eq!(at(&canvas, "row/house-2"), Some((second, [3.0, 1.0, 9.0])));

        let rows = view(&canvas).made;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].message.as_deref(), Some("a row of houses"));
        assert_eq!(
            rows.iter().map(|r| r.here).collect::<Vec<_>>(),
            [false, false, true]
        );

        // One undo takes the whole of it back.
        let undo = PersonIntent::Undo { own: true };
        canvas.app.world_mut().write_message(undo);
        canvas.frame();
        canvas.frame();
        assert!(at(&canvas, "row/house-3").is_some());
    }

    /// A preview message for one entity: its position where the hand has it.
    fn held_at(id: u64, name: &str, at: [f32; 3]) -> PersonPreview {
        PersonPreview(vec![patched(
            id,
            name,
            json!({"transform": {"position": at}}),
        )])
    }

    #[test]
    fn history_rows_and_the_log_count_what_the_world_holds_at_each_entry() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 0.0);
        canvas.frame();
        let spawn = |name: &str| json!([{"SpawnEntity": {"entity": {"name": name}}}]);
        let (status, body) = canvas.call("POST", "/ops", "", spawn("lamp"));
        assert!(status < 300, "{body}");
        let (status, body) = canvas.call("POST", "/ops", "", spawn("rope"));
        assert!(status < 300, "{body}");
        let first = canvas.live().world.entries()[0].id.clone().unwrap();
        // A branch off the first entry that takes the crate away.
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            &format!("at={first}"),
            json!([{"DeleteEntity": {"id": 1}}]),
        );
        assert!(status < 300, "{body}");
        canvas.frame();

        let rows = canvas.app.world().resource::<LiveHistory>().rows.clone();
        let (_, log) = canvas.call("GET", "/log", "", Value::Null);
        let entries = log["entries"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        let mut counts = Vec::new();
        for (row, entry) in rows.iter().zip(entries) {
            let (status, world) =
                canvas.call("GET", "/world", &format!("tip={}", row.id), Value::Null);
            assert_eq!(status, 200, "{world}");
            let shown = world["entities"].as_array().map_or(0, Vec::len);
            assert_eq!(
                row.entities,
                Some(shown),
                "{}: the row and the world",
                row.id
            );
            assert_eq!(
                entry["entities"],
                json!(shown),
                "{}: /log and the world",
                row.id
            );
            counts.push(shown);
        }
        // Main: the crate and the lamp, then the rope; the branch: the lamp alone.
        assert_eq!(counts, [2, 3, 1]);
    }

    /// Two entries on main, a crate then a lamp; the first's id.
    fn two_entries(canvas: &mut Canvas) -> String {
        for name in ["lamp", "rope"] {
            let (status, body) = canvas.call(
                "POST",
                "/ops",
                "",
                json!([{"SpawnEntity": {"entity": {"name": name}}}]),
            );
            assert!(status < 300, "{body}");
        }
        canvas.live().world.entries()[0].id.clone().unwrap()
    }

    #[test]
    fn a_bookmark_made_through_the_api_is_listed_gone_to_and_shown_on_its_row() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 0.0);
        canvas.frame();
        let first = two_entries(&mut canvas);
        let (status, body) = canvas.call(
            "POST",
            "/bookmark",
            "",
            json!({"name": "before the rope", "at": first}),
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["result"], "bookmarked");
        let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "main"}));
        assert_eq!(status, 422, "main is the head's: {body}");
        // One change at a time, as /goto takes a tip or a bookmark.
        for both in [
            json!({"name": "a", "remove": "before the rope"}),
            json!({"rename": ["before the rope", "b"], "name": "a"}),
        ] {
            let (status, body) = canvas.call("POST", "/bookmark", "", both.clone());
            assert_eq!(status, 400, "{both}: {body}");
            assert!(
                body["errors"][0]
                    .as_str()
                    .unwrap()
                    .contains("one change at a time")
            );
        }

        let (_, log) = canvas.call("GET", "/log", "", Value::Null);
        assert_eq!(log["bookmarks"], json!({"before the rope": first}), "{log}");
        canvas.frame();
        let rows = canvas.app.world().resource::<LiveHistory>().rows.clone();
        assert_eq!(rows[0].bookmarks, ["before the rope"]);
        assert!(rows[1].bookmarks.is_empty());

        // Gone to by name, in its own member; a tip and a bookmark together
        // are refused, so a name is never read where an id goes.
        let (status, body) =
            canvas.call("POST", "/goto", "", json!({"bookmark": "before the rope"}));
        assert_eq!(status, 200, "{body}");
        assert_eq!(canvas.live().view.tip(), Some(first.as_str()));
        let (status, _) = canvas.call(
            "POST",
            "/goto",
            "",
            json!({"bookmark": "before the rope", "tip": null}),
        );
        assert_eq!(status, 400);
        let (status, _) = canvas.call("POST", "/goto", "", json!({"bookmark": "nowhere"}));
        assert_eq!(status, 404);
        let (status, world) =
            canvas.call("GET", "/world", "bookmark=before%20the%20rope", Value::Null);
        assert_eq!(status, 200, "{world}");
        assert_eq!(world["entities"].as_array().map_or(0, Vec::len), 2);

        // The window's ask takes the same path.
        canvas
            .app
            .world_mut()
            .write_message(BookmarkAsk(BookmarkChange::Remove {
                name: "before the rope".into(),
            }));
        canvas.frame();
        canvas.frame();
        let rows = canvas.app.world().resource::<LiveHistory>().rows.clone();
        assert!(rows[0].bookmarks.is_empty(), "{rows:?}");
    }

    #[test]
    fn in_git_bookmarking_an_older_version_leaves_the_canvas_on_it() {
        let mut canvas = Canvas::open_with(json!([{"id": 1, "name": "crate"}]), false, 0.0, true);
        canvas.frame();
        let first = two_entries(&mut canvas);
        let dir = canvas.live().world.dir().to_path_buf();
        let keyframes = |dir: &Path| -> Vec<String> {
            live::git_history(dir, None)
                .unwrap()
                .iter()
                .map(|f| format!("{} {} — {}", &f.commit[..7], f.author, f.subject))
                .collect()
        };
        let before = keyframes(&dir);
        let (status, _) = canvas.call("POST", "/goto", "", json!({"tip": first}));
        assert_eq!(status, 200);
        let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "first"}));
        assert_eq!(status, 200, "{body}");
        // The default is the head, not the entry on screen.
        assert_eq!(body["at"], json!(canvas.live().world.main_tip()));
        let (status, body) = canvas.call(
            "POST",
            "/bookmark",
            "",
            json!({"name": "looking back", "at": first}),
        );
        assert_eq!(status, 200, "{body}");
        for _ in 0..4 {
            canvas.frame();
        }
        assert_eq!(
            canvas.live().view.tip(),
            Some(first.as_str()),
            "the canvas stays on the version the person looks at"
        );
        let status = canvas.live().status.clone().unwrap_or_default();
        assert!(!status.contains("git moved"), "{status}");
        // A bookmark is no keyframe: the replay walks the same commits.
        let (status, body) = canvas.call("POST", "/replay", "", Value::Null);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["commits"], json!(before));
    }

    /// The answer to the window's bookmark asks, as the last snapshot has it.
    fn answer_of(canvas: &Canvas) -> BookmarkAnswer {
        canvas
            .app
            .world()
            .resource::<LiveHistory>()
            .bookmark_answer
            .clone()
    }

    #[test]
    fn a_bookmark_waits_while_a_replay_or_a_proposal_holds_a_checkout_back() {
        for hold in ["replay", "proposal"] {
            let mut canvas =
                Canvas::open_with(json!([{"id": 1, "name": "crate"}]), false, 0.0, true);
            canvas.frame();
            two_entries(&mut canvas);
            let dir = canvas.live().world.dir().to_path_buf();
            let git = |args: &[&str]| {
                let out = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "git {args:?}");
                out.stdout
            };
            if hold == "replay" {
                let (status, body) = canvas.call("POST", "/replay", "seconds=10", Value::Null);
                assert_eq!(status, 200, "{body}");
            } else {
                canvas.live().review = true;
                let (status, body) = canvas.call(
                    "POST",
                    "/ops",
                    "",
                    json!([{"SpawnEntity": {"entity": {"name": "bell"}}}]),
                );
                assert_eq!(status, 202, "{body}");
            }
            git(&["checkout", "--quiet", "-b", "other", "HEAD~1"]);
            let package = git(&["show", "other:package.json"]);

            let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "x"}));
            assert_eq!(status, 409, "{hold}: {body}");
            assert!(
                body["why"].as_str().unwrap().contains(hold),
                "{hold}: {body}"
            );
            let asked = answer_of(&canvas).n;
            canvas
                .app
                .world_mut()
                .write_message(BookmarkAsk(BookmarkChange::Make {
                    name: "y".into(),
                    at: None,
                }));
            canvas.frame();
            let said = canvas.live().status.clone().unwrap_or_default();
            assert!(
                said.starts_with("refused: ") && said.contains(hold),
                "{hold}: {said}"
            );
            // Answered all the same, with the hold's reason: the panel's
            // wait ends.
            let answered = answer_of(&canvas);
            assert_eq!(answered.n, asked + 1, "{hold}");
            assert!(
                answered
                    .refused
                    .as_deref()
                    .unwrap_or_default()
                    .contains(hold),
                "{hold}: {answered:?}"
            );
            // The guard looks every half second: the checkout waits.
            for _ in 0..14 {
                canvas.frame();
            }
            assert_eq!(git(&["show", "other:package.json"]), package, "{hold}");
            assert_eq!(std::fs::read(dir.join("package.json")).unwrap(), package);
            assert_eq!(canvas.live().view.revision(), 2, "{hold}: held");

            // The hold ends; the checkout is followed as it was.
            if hold == "replay" {
                canvas.live().replay = None;
            } else {
                canvas.app.world_mut().write_message(ReviewDecision(false));
            }
            let mut followed = false;
            for _ in 0..14 {
                canvas.frame();
                followed |= canvas.live().view.revision() == 1;
            }
            assert!(followed, "{hold}: the checkout is followed");
            assert!(canvas.live().world.bookmarks().is_empty(), "{hold}");
            assert_eq!(git(&["show", "other:package.json"]), package, "{hold}");
        }
    }

    /// `git -C <dir> …`, which must succeed; its output.
    fn git_in(dir: &std::path::Path, args: &[&str]) -> Vec<u8> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localgpt.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        out.stdout
    }

    /// Frames until the canvas says it followed a checkout, at most fourteen
    /// (the guard looks every half second, a frame is 50 ms); then the
    /// revision it followed to.
    fn follow_to(canvas: &mut Canvas, revision: u64) {
        canvas.live().status = None;
        for _ in 0..14 {
            canvas.frame();
            let said = canvas.live().status.clone().unwrap_or_default();
            if said.starts_with("git moved to") {
                assert_eq!(canvas.live().view.revision(), revision, "{said}");
                // The frame after: the rows are published.
                canvas.frame();
                return;
            }
        }
        panic!("the checkout was not followed");
    }

    fn row_counts(canvas: &Canvas) -> Vec<Option<usize>> {
        let rows = &canvas.app.world().resource::<LiveHistory>().rows;
        rows.iter().map(|row| row.entities).collect()
    }

    #[test]
    fn after_a_followed_checkout_the_rows_and_their_counts_are_the_checkouts() {
        let mut canvas = Canvas::open_with(json!([{"id": 1, "name": "crate"}]), false, 0.0, true);
        canvas.frame();
        two_entries(&mut canvas);
        canvas.frame();
        assert_eq!(row_counts(&canvas), [Some(2), Some(3)]);
        let dir = canvas.live().world.dir().to_path_buf();
        git_in(&dir, &["checkout", "--quiet", "-b", "other", "HEAD~1"]);
        follow_to(&mut canvas, 1);
        assert_eq!(row_counts(&canvas), [Some(2)], "the rows of the checkout");
    }

    #[test]
    fn an_entry_whose_fold_stops_has_no_count_in_the_log_or_its_row() {
        // The authority never appends an entry that does not apply to its
        // parent; a checkout can bring one in. Here another tool appended a
        // line to ops.jsonl, on a branch off main, that deletes the crate its
        // parent already deleted, and committed it.
        let mut canvas = Canvas::open_with(json!([{"id": 1, "name": "crate"}]), false, 0.0, true);
        canvas.frame();
        let first = two_entries(&mut canvas);
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            &format!("at={first}"),
            json!([{"DeleteEntity": {"id": 1}}]),
        );
        assert!(status < 300, "{body}");
        canvas.frame();
        let dir = canvas.live().world.dir().to_path_buf();
        let log_path = dir.join("ops.jsonl");
        let text = std::fs::read_to_string(&log_path).unwrap();
        let mut again: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        again["parent"] = again["id"].clone();
        again["id"] = json!("a-line-another-tool-wrote");
        again["revision"] = json!(again["revision"].as_u64().unwrap() + 1);
        git_in(&dir, &["checkout", "--quiet", "-b", "other"]);
        std::fs::write(&log_path, format!("{text}{again}\n")).unwrap();
        git_in(
            &dir,
            &["commit", "--quiet", "-am", "a line from another tool"],
        );
        // Main is still the second entry: the package opens.
        follow_to(&mut canvas, 2);
        assert_eq!(canvas.live().view.history().len(), 4, "the checkout's log");

        let (status, log) = canvas.call("GET", "/log", "", Value::Null);
        assert_eq!(status, 200, "{log}");
        let counts: Vec<&Value> = log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| &entry["entities"])
            .collect();
        assert_eq!(
            counts,
            [&json!(2), &json!(3), &json!(1), &Value::Null],
            "{log}"
        );
        assert_eq!(row_counts(&canvas), [Some(2), Some(3), Some(1), None]);
    }

    /// The answer the window's name field reads: one per window ask,
    /// taken or refused, with its own reason, apart from the status.
    #[test]
    fn each_window_bookmark_ask_is_answered_in_the_snapshot_and_no_api_one_is() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 0.0);
        canvas.frame();
        two_entries(&mut canvas);
        let answer = |canvas: &mut Canvas| {
            canvas
                .app
                .world()
                .resource::<LiveHistory>()
                .bookmark_answer
                .clone()
        };
        let start = answer(&mut canvas).n;
        let ask = |canvas: &mut Canvas, name: &str| {
            canvas
                .app
                .world_mut()
                .write_message(BookmarkAsk(BookmarkChange::Make {
                    name: name.into(),
                    at: None,
                }));
        };
        // Refused: the answer moves and says why.
        ask(&mut canvas, "main");
        canvas.frame();
        let refused = answer(&mut canvas);
        assert_eq!(refused.n, start + 1);
        assert!(
            refused
                .refused
                .as_deref()
                .unwrap()
                .contains("names the head"),
            "{refused:?}"
        );
        // Taken: it moves, with no reason.
        ask(&mut canvas, "moat");
        canvas.frame();
        assert_eq!(
            answer(&mut canvas),
            BookmarkAnswer {
                n: start + 2,
                refused: None
            }
        );
        // An ask through the API is the API's: the window's answer stays.
        let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "jetty"}));
        assert_eq!(status, 200, "{body}");
        canvas.frame();
        assert_eq!(answer(&mut canvas).n, start + 2);
        // A refused ask and a refused seek in one frame: the status is the
        // seek's, the answer keeps the bookmark's own reason.
        ask(&mut canvas, "main");
        canvas
            .app
            .world_mut()
            .write_message(SeekTo(Some("sha256:nowhere".into())));
        canvas.frame();
        let both = answer(&mut canvas);
        assert_eq!(both.n, start + 3);
        assert!(
            both.refused.as_deref().unwrap().contains("names the head"),
            "{both:?}"
        );
        let status = canvas
            .app
            .world()
            .resource::<LiveHistory>()
            .status
            .clone()
            .unwrap_or_default();
        assert!(
            status.starts_with("refused: ") && !status.contains("names the head"),
            "the seek's: {status}"
        );
    }

    #[test]
    fn a_bookmark_waits_while_a_drag_is_held() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 0.0);
        canvas.frame();
        two_entries(&mut canvas);
        canvas
            .app
            .insert_resource(super::super::canvas_edit::CanvasGesture::held());
        let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "x"}));
        assert_eq!(status, 409, "{body}");
        assert!(body["why"].as_str().unwrap().contains("drag"), "{body}");
        let asked = answer_of(&canvas).n;
        canvas
            .app
            .world_mut()
            .write_message(BookmarkAsk(BookmarkChange::Make {
                name: "y".into(),
                at: None,
            }));
        canvas.frame();
        let said = canvas.live().status.clone().unwrap_or_default();
        assert!(
            said.starts_with("refused: ") && said.contains("drag"),
            "{said}"
        );
        // Answered all the same, with the drag's reason.
        let answered = answer_of(&canvas);
        assert_eq!(answered.n, asked + 1);
        assert!(
            answered
                .refused
                .as_deref()
                .unwrap_or_default()
                .contains("drag"),
            "{answered:?}"
        );
        assert!(canvas.live().world.bookmarks().is_empty());
        // Released, the same ask takes.
        canvas
            .app
            .world_mut()
            .remove_resource::<super::super::canvas_edit::CanvasGesture>();
        let (status, body) = canvas.call("POST", "/bookmark", "", json!({"name": "x"}));
        assert_eq!(status, 200, "{body}");
    }

    #[test]
    fn a_seek_ends_a_held_preview() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 0.0);
        canvas.frame();
        canvas
            .app
            .world_mut()
            .write_message(held_at(1, "crate", [5.0, 0.0, 0.0]));
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        // A seek to where the canvas already is moves nothing but the hold.
        canvas.app.world_mut().write_message(SeekTo(None));
        canvas.frame();
        assert!(canvas.live().held.is_empty());
        near_v(canvas.drawn(1), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_proposal_ends_a_held_preview_and_its_decision_does_not_bring_it_back() {
        let mut canvas = Canvas::open(
            json!([{"id": 1, "name": "crate"}, {"id": 2, "name": "lamp"}]),
            true,
            0.0,
        );
        canvas.frame();
        canvas
            .app
            .world_mut()
            .write_message(held_at(1, "crate", [5.0, 0.0, 0.0]));
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 2, "patch": {"transform": {"position": [0, 0, 7]}}}}]),
        );
        assert_eq!(status, 202, "{body}");
        assert!(canvas.live().held.is_empty());
        near_v(canvas.drawn(1), [0.0, 0.0, 0.0]);
        canvas.app.world_mut().write_message(ReviewDecision(false));
        canvas.frame();
        assert!(canvas.live().held.is_empty());
        near_v(canvas.drawn(1), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_preview_of_the_documents_own_values_ends_a_held_preview() {
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), false, 2.0);
        canvas.frame();
        canvas
            .app
            .world_mut()
            .write_message(held_at(1, "prop", [5.0, 0.0, 0.0]));
        canvas.frame();
        assert!(!canvas.live().held.is_empty());
        // The hand comes back to where the document stands it.
        canvas
            .app
            .world_mut()
            .write_message(held_at(1, "prop", [0.0, 0.0, 0.0]));
        canvas.frame();
        assert!(canvas.live().held.is_empty());
        // So another author's move of it shows: nothing holds it back.
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "author=agent",
            json!([{"ModifyEntity": {"id": 1, "patch": {"transform": {"position": [2, 0, 0]}}}}]),
        );
        assert_eq!(status, 200, "{body}");
        canvas.frame();
        near_v(canvas.drawn(1), [2.0, 1.0, 0.0]);
    }

    /// An actor keyed from the origin to [4, 0, 0] over four seconds.
    fn keyed_actor(id: u64) -> Value {
        json!({"id": id, "name": "actor",
               "ext-cinematography": {"track": {"channels": {"translation": [
                   {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}})
    }

    #[test]
    fn a_drag_in_motion_draws_a_prop_on_its_bob_and_an_actor_on_its_keys() {
        // The bobbing prop, the clock at its crest: dragged along x, one
        // message a frame, then the same message again, then none.
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), false, 2.0);
        canvas.frame();
        for x in [5.0, 6.0, 7.0, 7.0] {
            canvas
                .app
                .world_mut()
                .write_message(held_at(1, "prop", [x, 0.0, 0.0]));
            canvas.frame();
            near_v(canvas.drawn(1), [x, 1.0, 0.0]);
        }
        canvas.frame();
        near_v(canvas.drawn(1), [7.0, 1.0, 0.0]);

        // A keyed actor, two seconds in: a drag of its turn leaves it on
        // its keys, not where it was authored.
        let mut canvas = Canvas::open(json!([keyed_actor(1)]), false, 2.0);
        canvas.frame();
        near_v(canvas.drawn(1), [2.0, 0.0, 0.0]);
        canvas
            .app
            .world_mut()
            .write_message(PersonPreview(vec![patched(
                1,
                "actor",
                json!({"transform": {"rotation_degrees": [0, 45, 0]}}),
            )]));
        canvas.frame();
        near_v(canvas.drawn(1), [2.0, 0.0, 0.0]);
    }

    #[test]
    fn an_edit_to_a_bobbing_prop_is_drawn_on_its_bob_in_the_frame_it_lands() {
        let moved = || json!([{"ModifyEntity": {"id": 1, "patch": {"transform": {"position": [5, 0, 0]}}}}]);
        // An agent's commit.
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), false, 2.0);
        canvas.frame();
        let (status, body) = canvas.call("POST", "/ops", "", moved());
        assert_eq!(status, 200, "{body}");
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);

        // A proposal, its rejection, and a proposal accepted.
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), true, 2.0);
        canvas.frame();
        let (status, body) = canvas.call("POST", "/ops", "", moved());
        assert_eq!(status, 202, "{body}");
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        canvas.app.world_mut().write_message(ReviewDecision(false));
        canvas.frame();
        near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
        let (status, body) = canvas.call("POST", "/ops", "", moved());
        assert_eq!(status, 202, "{body}");
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        canvas.app.world_mut().write_message(ReviewDecision(true));
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
    }

    #[test]
    fn a_spawned_entity_that_time_moves_is_posed_in_the_frame_it_lands() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), false, 2.0);
        canvas.frame();
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"SpawnEntity": {"entity": {"name": "lamp",
                    "transform": {"position": [0, 0, 3]},
                    "behaviors": [{"Bob": {"amplitude": 1, "frequency": 0.125}}]}}}]),
        );
        assert_eq!(status, 200, "{body}");
        near_v(canvas.named("lamp"), [0.0, 1.0, 3.0]);
    }

    #[test]
    fn a_checkout_under_the_window_is_drawn_from_its_own_document_in_the_frame_it_is_followed() {
        let mut canvas = Canvas::open(json!([bobbing(1, "prop", [0.0; 3])]), false, 2.0);
        let dir = canvas.live().world.dir().to_path_buf();
        live::init_git(&dir).unwrap();
        // The handle learns git's head, as one opened on a repository does.
        canvas.live().world.reopen().unwrap();
        canvas.frame();
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 1, "patch": {"transform": {"position": [5, 0, 0]}}}}]),
        );
        assert_eq!(status, 200, "{body}");
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
        let checkout = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["checkout", "--quiet", "HEAD~1"])
            .status()
            .unwrap();
        assert!(checkout.success());
        // The guard looks every half second: ten frames.
        let mut followed = false;
        for frame in 0..14 {
            canvas.frame();
            followed |= canvas.live().view.revision() == 0;
            if followed {
                near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
                let source = canvas
                    .app
                    .world()
                    .resource::<super::super::behaviors::LivePresentation>()
                    .source()
                    .clone();
                assert_eq!(
                    source.entities[0].transform.position,
                    [0.0, 0.0, 0.0],
                    "frame {frame}"
                );
            } else {
                near_v(canvas.drawn(1), [5.0, 1.0, 0.0]);
            }
        }
        assert!(followed, "the canvas followed the checkout");
    }

    #[test]
    fn a_commit_while_a_timed_picture_is_in_flight_leaves_the_picture_its_moment() {
        let mut canvas = Canvas::open(
            json!([keyed_actor(1), bobbing(2, "lamp", [0.0, 0.0, 3.0])]),
            false,
            1.0,
        );
        canvas.app.world_mut().spawn((
            Transform::from_xyz(0.0, 2.0, 8.0),
            Projection::default(),
            FlyCam,
        ));
        canvas.frame();
        let (status, body) = canvas.call("GET", "/screenshot", "time_s=3", Value::Null);
        assert_eq!(status, 200, "{body}");
        near_v(canvas.drawn(1), [3.0, 0.0, 0.0]);
        // Another author's commit lands while the picture is taken.
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 2, "patch": {"transform": {"position": [0, 0, 7]}}}}]),
        );
        assert_eq!(status, 200, "{body}");
        near_v(canvas.drawn(1), [3.0, 0.0, 0.0]);
        for _ in 0..10 {
            if canvas.live().sampled_shots.is_empty() {
                break;
            }
            canvas.frame();
        }
        assert!(canvas.live().sampled_shots.is_empty());
        canvas.frame();
        near_v(canvas.drawn(1), [1.0, 0.0, 0.0]);
        near_v(canvas.drawn(2), [0.0, std::f32::consts::FRAC_1_SQRT_2, 7.0]);
    }

    #[test]
    fn a_replayed_frame_is_drawn_from_its_own_document_and_a_refusal_meanwhile_keeps_it() {
        let mut canvas = Canvas::open(
            json!([
                bobbing(1, "prop", [0.0; 3]),
                {"id": 2, "name": "crate", "transform": {"position": [0, 0, 5]}}
            ]),
            false,
            2.0,
        );
        canvas.frame();
        near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
        // From a view at the head, one frame back: the prop stood at
        // [3, 0, 0] then, and the crate, which nothing moves, at [3, 0, 5].
        let head = canvas.live().world.head_manifest().clone();
        let mut then = head.clone();
        then.entities[0].transform.position = [3.0, 0.0, 0.0];
        then.entities[1].transform.position = [3.0, 0.0, 5.0];
        let dir = canvas.live().world.dir().to_path_buf();
        let (_, assets) = channel();
        canvas.live().replay = Some(Replay {
            frames: vec![live::Snapshot {
                commit: "c1".into(),
                author: "someone".into(),
                subject: "then".into(),
                manifest: then,
            }],
            next: 0,
            timer: Timer::from_seconds(0.01, TimerMode::Repeating),
            shown: head,
            roots: std::collections::HashMap::from([("c1".to_string(), Ok(dir))]),
            assets: Mutex::new(assets),
        });
        for _ in 0..10 {
            if canvas.live().replay.as_ref().is_some_and(|r| r.next == 1) {
                break;
            }
            canvas.frame();
        }
        canvas.live().replay.as_mut().unwrap().timer.pause();
        canvas.frame();
        near_v(canvas.drawn(1), [3.0, 1.0, 0.0]);
        near_v(canvas.drawn(2), [3.0, 0.0, 5.0]);
        // A person's edit meanwhile is refused; the frame stays on screen,
        // the crate too, which no clock would put back.
        canvas.app.world_mut().write_message(PersonIntent::Patch {
            edits: vec![
                patched(1, "prop", json!({"name": "post"})),
                patched(2, "crate", json!({"name": "box"})),
            ],
            what: "rename".into(),
        });
        canvas.frame();
        let status = canvas.live().status.clone().unwrap_or_default();
        assert!(status.starts_with("refused"), "{status}");
        near_v(canvas.drawn(2), [3.0, 0.0, 5.0]);
        canvas.frame();
        near_v(canvas.drawn(1), [3.0, 1.0, 0.0]);
        near_v(canvas.drawn(2), [3.0, 0.0, 5.0]);
        // Over: the document's prop again.
        canvas.live().replay.as_mut().unwrap().timer.unpause();
        for _ in 0..10 {
            if canvas.live().replay.is_none() {
                break;
            }
            canvas.frame();
        }
        canvas.frame();
        near_v(canvas.drawn(1), [0.0, 1.0, 0.0]);
        near_v(canvas.drawn(2), [0.0, 0.0, 5.0]);
    }

    /// What a person's gesture leaves in the scene before the canvas reads
    /// it: the entity where the hand dropped it.
    fn dropped(canvas: &mut Canvas, name: &str, at: [f32; 3]) -> PersonIntent {
        let registry = canvas
            .app
            .world()
            .resource::<super::super::registry::NameRegistry>();
        let entity = registry.get_entity(name).unwrap();
        let id = canvas
            .app
            .world()
            .get::<GenEntity>(entity)
            .unwrap()
            .world_id
            .0;
        canvas
            .app
            .world_mut()
            .get_mut::<Transform>(entity)
            .unwrap()
            .translation = Vec3::from_array(at);
        PersonIntent::Transform(vec![super::super::canvas_edit::Moved {
            id,
            name: name.into(),
            position: Some(at),
            turn: Quat::IDENTITY,
            scale_by: [1.0; 3],
        }])
    }

    #[test]
    fn a_refused_edit_during_a_proposal_leaves_the_proposal_drawn() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), true, 0.0);
        canvas.frame();
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 1, "patch": {"transform": {"position": [5, 0, 0]}}}}]),
        );
        assert_eq!(status, 202, "{body}");
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        // The person drags the proposed crate meanwhile: refused, and it is
        // put back where the proposal stands it, not where the document does.
        let intent = dropped(&mut canvas, "crate", [7.0, 0.0, 0.0]);
        canvas.app.world_mut().write_message(intent);
        canvas.frame();
        let status = canvas.live().status.clone().unwrap_or_default();
        assert!(status.starts_with("refused"), "{status}");
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        // Accepted: committed where it was proposed, and drawn there.
        canvas.app.world_mut().write_message(ReviewDecision(true));
        canvas.frame();
        near_v(canvas.drawn(1), [5.0, 0.0, 0.0]);
        let committed = canvas.live().view.doc().get(1).unwrap().transform.position;
        assert_eq!(committed, [5.0, 0.0, 0.0]);
    }

    #[test]
    fn a_refused_drag_of_what_a_proposal_spawns_puts_it_back_where_proposed() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "crate"}]), true, 0.0);
        canvas.frame();
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"SpawnEntity": {"entity": {"name": "lamp",
                    "transform": {"position": [4, 0, 0]}}}}]),
        );
        assert_eq!(status, 202, "{body}");
        canvas.frame();
        near_v(canvas.named("lamp"), [4.0, 0.0, 0.0]);
        // The document has no lamp yet: the proposal does, and the refusal
        // puts it back from there.
        let intent = dropped(&mut canvas, "lamp", [9.0, 0.0, 0.0]);
        canvas.app.world_mut().write_message(intent);
        canvas.frame();
        let status = canvas.live().status.clone().unwrap_or_default();
        assert!(status.starts_with("refused"), "{status}");
        near_v(canvas.named("lamp"), [4.0, 0.0, 0.0]);
    }

    #[test]
    fn a_timed_screenshot_during_a_proposal_pictures_the_proposal_at_that_time() {
        let mut canvas = Canvas::open(json!([{"id": 1, "name": "actor"}]), true, 1.0);
        canvas.app.world_mut().spawn((
            Transform::from_xyz(0.0, 2.0, 8.0),
            Projection::default(),
            FlyCam,
        ));
        let (status, body) = canvas.call(
            "POST",
            "/ops",
            "",
            json!([{"ModifyEntity": {"id": 1, "patch": {"ext-cinematography": {"track": {
                "channels": {"translation": [
                    {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}}}}]),
        );
        assert_eq!(status, 202, "{body}");
        canvas.frame();
        canvas.frame();
        // The proposal's keys play at the playhead before it is accepted.
        near_v(canvas.drawn(1), [1.0, 0.0, 0.0]);
        let (status, body) = canvas.call("GET", "/screenshot", "time_s=3", Value::Null);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["time_s"], json!(3.0));
        // For the frames the picture takes, the actor stands at 3 s.
        near_v(canvas.drawn(1), [3.0, 0.0, 0.0]);
        for _ in 0..10 {
            if canvas.live().sampled_shots.is_empty() {
                break;
            }
            near_v(canvas.drawn(1), [3.0, 0.0, 0.0]);
            canvas.frame();
        }
        assert!(canvas.live().sampled_shots.is_empty());
        // Then at the playhead's second again.
        canvas.frame();
        near_v(canvas.drawn(1), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_plain_picture_waits_for_a_timed_one_and_shows_the_present() {
        // The actor keyed 0 → 4 m over four seconds; the playhead at 0.
        let mut canvas = Canvas::open(
            json!([{"id": 1, "name": "actor",
                    "ext-cinematography": {"track": {"channels": {"translation": [
                        {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}}]),
            false,
            0.0,
        );
        canvas.app.world_mut().spawn((
            Transform::from_xyz(0.0, 2.0, 8.0),
            Projection::default(),
            FlyCam,
        ));
        canvas.frame();
        let before = canvas.plain_pictures();
        fn thumbs(canvas: &mut Canvas) -> Mut<'_, super::super::shots::ThumbsDirty> {
            canvas
                .app
                .world_mut()
                .resource_mut::<super::super::shots::ThumbsDirty>()
        }
        thumbs(&mut canvas).0 = false;
        // An agent asks for both at once: the present, and two seconds in.
        let plain = canvas.send("GET", "/screenshot", "", Value::Null);
        let timed = canvas.send("GET", "/screenshot", "time_s=2", Value::Null);
        let mut taken_at = None;
        for frame in 0..12 {
            canvas.frame();
            let x = canvas.drawn(1).x;
            let busy = !canvas.live().sampled_shots.is_empty();
            if taken_at.is_none() && canvas.plain_pictures() > before {
                taken_at = Some(frame);
                assert!(!busy, "frame {frame}: a moment is still being taken");
                assert!(
                    x.abs() < 1e-5,
                    "frame {frame}: the plain picture saw x = {x}"
                );
            }
            if busy {
                assert!((x - 2.0).abs() < 1e-5, "frame {frame}: x = {x}");
                assert!(
                    taken_at.is_none(),
                    "frame {frame}: the plain one came first"
                );
            }
        }
        assert!(taken_at.is_some(), "the plain picture was taken");
        assert_eq!(canvas.plain_pictures(), before + 1);
        for reply in [plain, timed] {
            assert_eq!(reply.try_recv().unwrap().status, 200);
        }
        // The thumbnails are told to render again from the clock's poses.
        assert!(thumbs(&mut canvas).0);
    }

    #[test]
    fn the_lint_reports_the_look_the_picture_has_for_a_camera_with_no_level_right() {
        let world: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3, "meta": {"name": "overhead"},
            "entities": [
                {"id": 1, "name": "crate", "shape": {"Cuboid": {"x": 1.0, "y": 1.0, "z": 1.0}}},
                {"id": 2, "name": "top", "transform": {"position": [0, 6, 0]},
                 "ext-cinematography": {"camera": {"aim_entity": 1}}},
                {"id": 3, "name": "worm", "transform": {"position": [0, -6, 0]},
                 "ext-cinematography": {"camera": {"aim_entity": 1}}},
                {"id": 4, "name": "on", "transform": {"position": [0, 0, 5], "rotation_degrees": [0, 40, 0]},
                 "ext-cinematography": {"camera": {"aim": [0, 0, 5]}}}
            ]
        }))
        .unwrap();
        for time in [None, Some(2.0)] {
            let report = lint::lint_at(&world, time).unwrap();
            for name in ["top", "worm", "on"] {
                let shot = report.shots.iter().find(|s| s.name == name).unwrap();
                let entity = world
                    .entities
                    .iter()
                    .find(|e| e.name.as_str() == name)
                    .unwrap();
                let picture = localgpt_world_bevy::camera::shot_camera_in(entity, &world)
                    .unwrap()
                    .transform;
                let as_vec = |v: [f64; 3]| Vec3::from_array(v.map(|c| c as f32));
                near_v(*picture.forward(), as_vec(shot.view.forward).to_array());
                near_v(*picture.up(), as_vec(shot.view.up).to_array());
            }
        }
    }

    #[test]
    fn a_query_parameter_reads_back_as_the_client_meant_it() {
        // An entry id through a client that encodes its query string.
        assert_eq!(
            param("at=sha256%3Aabc&author=claude", "at").as_deref(),
            Some("sha256:abc")
        );
        assert_eq!(param("author=a+b", "author").as_deref(), Some("a b"));
        assert_eq!(param("author=a%2Bb", "author").as_deref(), Some("a+b"));
        // Malformed escapes are kept, not dropped.
        assert_eq!(param("x=100%", "x").as_deref(), Some("100%"));
        assert_eq!(param("x=%zz", "x").as_deref(), Some("%zz"));
        assert_eq!(param("y=1", "x"), None);
    }
}
