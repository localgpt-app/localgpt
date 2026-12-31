//! Dictation: the person speaks, a model on this computer writes it down,
//! and the words go where they would have typed them.
//!
//! The window records the microphone (`mic`) and links no model runtime: the
//! model runs in a `localgpt audio listen` it starts (`listener`), so a
//! dictation costs a gigabyte of memory only from the first one until
//! [`UNLOAD`] after the last. Speech is written a phrase at a time, each as
//! it ends. Nothing is written to disk or sent anywhere, and no words of it
//! are ever followed by Enter: what an agent is told is the person's to send.
//!
//! This is the state of it, with no interface: `shell/voice.rs` has the key,
//! the button, the panel and the pill, and puts the words in their place.

pub mod listener;
pub mod mic;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use localgpt_audio_models::catalog::SPEECH;
use localgpt_audio_models::dictation::{PROTOCOL, Say};
use localgpt_audio_models::{installed, models_dir};
use serde::{Deserialize, Serialize};

use listener::{Listener, Told};
use mic::{End, Heard, Recording, Source};

/// A recording to dictate from in place of a microphone, for a check
/// without a voice or on a computer without one: heard at the pace it was
/// spoken, then silence.
pub const LOCALGPT_APP_VOICE_FILE: &str = "LOCALGPT_APP_VOICE_FILE";

/// The model's memory is given back this long after the last dictation.
pub const UNLOAD: Duration = Duration::from_secs(5 * 60);
/// Nothing said for this long ends a dictation: one left on by mistake.
pub const SILENCE: Duration = Duration::from_secs(60);
/// The longest the model may take to load, or to write what is left at the
/// end without a word of progress.
const PATIENCE: Duration = Duration::from_secs(60);

/// Whether the speech model runs on this kind of computer: ONNX Runtime has
/// no build for an Intel Mac.
pub const RUNS_HERE: bool = !cfg!(all(target_os = "macos", target_arch = "x86_64"));

/// Where a dictation's words go: where it was started, wherever the person
/// is by the time they come.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A terminal's tab.
    Terminal(String),
    /// A text field.
    Field(egui::Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The microphone is not recording yet.
    Opening,
    Listening,
    /// The person is done; the last words are being written.
    Finishing,
}

/// Something to say about a dictation, for a few seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// It went wrong, rather than ended.
    pub bad: bool,
    pub until: Instant,
}

/// Wakes the window to show something.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

type Opener = Box<dyn FnOnce() -> Result<Source, String> + Send>;

/// What a dictation needs of the computer, so a test can play it.
pub struct Hands {
    pub installed: Box<dyn Fn() -> bool>,
    pub listener: Box<dyn Fn(Wake) -> Result<Listener, String>>,
    pub microphone: Box<dyn Fn(Option<String>) -> Opener>,
}

impl Default for Hands {
    fn default() -> Self {
        Self {
            installed: Box::new(|| models_dir().is_some_and(|dir| installed(&dir, &SPEECH))),
            listener: Box::new(|wake| {
                let program = listener::program().ok_or(
                    "The localgpt command, which runs the speech model, is not beside this app or \
                     on PATH. Build it with `cargo build -p localgpt --features audio`.",
                )?;
                Listener::start(&program, move || wake())
            }),
            microphone: Box::new(|wanted| {
                if let Some(file) = std::env::var_os(LOCALGPT_APP_VOICE_FILE) {
                    return Box::new(move || played(PathBuf::from(file)));
                }
                Box::new(move || mic::open(wanted.as_deref()))
            }),
        }
    }
}

struct Session {
    id: u64,
    target: Target,
    recording: Recording,
    phase: Phase,
    /// The microphone has recorded.
    opened: bool,
    started: Instant,
    /// Speech is being heard, and when it last was.
    speaking: bool,
    spoke: Instant,
    /// When the listener last said anything of it, or it was ended.
    news: Instant,
    /// Any words have come.
    said: bool,
}

/// What the pill shows.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub phase: Phase,
    pub target: Target,
    /// The model is still loading; what is said meanwhile is kept.
    pub loading: bool,
    pub speaking: bool,
    /// How loud, 0 to 1.
    pub level: f32,
    pub elapsed: Duration,
}

/// What the app remembers of it between launches.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// The chosen microphone; none is the system's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    microphone: Option<String>,
}

pub struct Voice {
    hands: Hands,
    wake: Wake,
    listener: Option<Listener>,
    session: Option<Session>,
    /// The last dictation's number.
    last: u64,
    /// When the listener was last needed.
    used: Instant,
    notice: Option<Notice>,
    microphone: Option<String>,
    /// Where the choice of microphone is kept (`<state>/app-voice.json`).
    path: Option<PathBuf>,
}

impl Voice {
    pub fn new(hands: Hands, wake: Wake, path: Option<PathBuf>) -> Self {
        let kept: Kept = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self {
            hands,
            wake,
            listener: None,
            session: None,
            last: 0,
            used: Instant::now(),
            notice: None,
            microphone: kept.microphone,
            path,
        }
    }

    /// The speech model is installed: dictation is on.
    pub fn installed(&self) -> bool {
        RUNS_HERE && (self.hands.installed)()
    }

    /// A dictation is being heard or written.
    pub fn busy(&self) -> bool {
        self.session.is_some()
    }

    pub fn microphone(&self) -> Option<&str> {
        self.microphone.as_deref()
    }

    /// Record from this microphone from now on; none is the system's own.
    pub fn choose(&mut self, microphone: Option<String>) {
        self.microphone = microphone;
        let kept = Kept {
            microphone: self.microphone.clone(),
        };
        if let (Some(path), Ok(json)) = (&self.path, serde_json::to_vec_pretty(&kept)) {
            let made = path.parent().map_or(Ok(()), std::fs::create_dir_all);
            if let Err(e) = made.and_then(|()| std::fs::write(path, json)) {
                tracing::warn!("keeping the microphone in {}: {e}", path.display());
            }
        }
    }

    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        let text = text.into();
        // Longer ones take longer to read.
        let stays = Duration::from_millis(2500 + 45 * text.len() as u64);
        self.notice = Some(Notice {
            text,
            bad,
            until: Instant::now() + stays,
        });
        (self.wake)();
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn dismiss(&mut self) {
        self.notice = None;
    }

    /// Listen, for `target`. The microphone opens and the model loads side
    /// by side, and what is said before it has is kept for it.
    pub fn start(&mut self, target: Target) {
        if self.session.is_some() {
            return;
        }
        self.notice = None;
        if self.listener.is_none() {
            match (self.hands.listener)(self.wake.clone()) {
                Ok(listener) => self.listener = Some(listener),
                Err(why) => return self.say(why, true),
            }
        }
        let Some(listener) = &self.listener else {
            return;
        };
        self.last += 1;
        let now = Instant::now();
        let wake = self.wake.clone();
        self.session = Some(Session {
            id: self.last,
            target,
            recording: mic::record(
                self.last,
                (self.hands.microphone)(self.microphone.clone()),
                listener.asks.clone(),
                move || wake(),
            ),
            phase: Phase::Opening,
            opened: false,
            started: now,
            speaking: false,
            spoke: now,
            news: now,
            said: false,
        });
    }

    /// The person is done speaking: the rest is written, then it ends.
    pub fn stop(&mut self) {
        if let Some(session) = &mut self.session
            && session.phase != Phase::Finishing
        {
            session.recording.end(End::Stop);
            session.phase = Phase::Finishing;
            session.news = Instant::now();
        }
    }

    /// Forget what is not written yet. What has landed stays.
    pub fn cancel(&mut self) {
        if let Some(session) = self.session.take() {
            session.recording.end(End::Cancel);
            self.used = Instant::now();
        }
    }

    pub fn view(&self) -> Option<View> {
        self.session.as_ref().map(|s| View {
            phase: s.phase,
            target: s.target.clone(),
            loading: self.listener.as_ref().is_some_and(|l| !l.ready),
            speaking: s.speaking,
            level: s.recording.level(),
            elapsed: s.started.elapsed(),
        })
    }

    /// Take in what the microphone and the listener said; the phrases
    /// written since the last time, with where they go.
    pub fn tick(&mut self, now: Instant) -> Vec<(Target, String)> {
        if self.notice.as_ref().is_some_and(|n| now >= n.until) {
            self.notice = None;
        }
        self.hear();
        let words = self.told();
        self.mind(now);
        words
    }

    /// The microphone's news.
    fn hear(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        let news: Vec<Heard> = session.recording.heard.try_iter().collect();
        for heard in news {
            let Some(session) = &mut self.session else {
                return;
            };
            match heard {
                Heard::Open { fell_back } => {
                    if session.phase == Phase::Opening {
                        session.phase = Phase::Listening;
                    }
                    session.opened = true;
                    session.started = Instant::now();
                    session.spoke = session.started;
                    if fell_back {
                        self.say(
                            "The microphone you chose isn't connected, so this is the system's.",
                            false,
                        );
                    }
                }
                Heard::Mute => self.say(mic::NOT_ALLOWED, true),
                Heard::Lost(why) => {
                    if session.opened {
                        // What it heard before it went is still written.
                        session.phase = Phase::Finishing;
                        session.news = Instant::now();
                    } else {
                        self.session = None;
                    }
                    self.say(why, true);
                }
            }
        }
    }

    /// The listener's.
    fn told(&mut self) -> Vec<(Target, String)> {
        let news: Vec<Told> = match &self.listener {
            Some(listener) => listener.told.try_iter().collect(),
            None => return Vec::new(),
        };
        let mut words = Vec::new();
        for told in news {
            // Whether it is about the dictation there is now.
            let current = |id: u64| move |s: &&mut Session| s.id == id;
            match told {
                Told::Say(Say::Ready { protocol }) if protocol == PROTOCOL => {
                    if let Some(listener) = &mut self.listener {
                        listener.ready = true;
                    }
                }
                Told::Say(Say::Ready { .. }) => {
                    self.give_up(
                        "The localgpt command beside this app is another version. Build both again.",
                    );
                    return words;
                }
                Told::Say(Say::Hearing { id, speech }) => {
                    if let Some(session) = self.session.as_mut().filter(current(id)) {
                        session.speaking = speech;
                        session.spoke = Instant::now();
                        session.news = session.spoke;
                    }
                }
                Told::Say(Say::Phrase { id, text }) => {
                    if let Some(session) = self.session.as_mut().filter(current(id)) {
                        session.said = true;
                        session.news = Instant::now();
                        words.push((session.target.clone(), text));
                    }
                }
                Told::Say(Say::Failed { id: Some(id), why }) => {
                    if self.session.as_mut().filter(current(id)).is_some() {
                        self.say(format!("Some of it could not be written: {why}"), true);
                    }
                }
                Told::Say(Say::Failed { id: None, why }) => {
                    self.give_up(&format!("The speech model did not load: {why}"));
                    return words;
                }
                Told::Say(Say::Done { id }) => {
                    if let Some(said) = self.session.as_mut().filter(current(id)).map(|s| s.said) {
                        self.session = None;
                        self.used = Instant::now();
                        if !said && self.notice.is_none() {
                            self.say("No words were heard.", false);
                        }
                    }
                }
                Told::Ended(last) => {
                    let waited = self.session.is_some();
                    self.listener = None;
                    self.session = None;
                    if waited {
                        self.say(listener::why(&last), true);
                    }
                    return words;
                }
            }
        }
        words
    }

    /// What time alone ends.
    fn mind(&mut self, now: Instant) {
        let late = self
            .listener
            .as_ref()
            .is_some_and(|l| !l.ready && now.saturating_duration_since(l.started) > PATIENCE);
        let Some(session) = &self.session else {
            if self.listener.is_some() && now.saturating_duration_since(self.used) > UNLOAD {
                tracing::debug!("the speech model is given up until the next dictation");
                self.listener = None;
            }
            return;
        };
        let stuck = session.phase == Phase::Finishing
            && now.saturating_duration_since(session.news) > PATIENCE;
        let silent = session.phase == Phase::Listening
            && !session.speaking
            && now.saturating_duration_since(session.spoke) > SILENCE;
        if late || stuck {
            self.give_up("The speech model took too long, so it was stopped. Try again.");
        } else if silent {
            self.stop();
            self.say("Stopped listening after a minute with nothing said.", false);
        }
    }

    /// End the listener and what it was hearing, and say why.
    fn give_up(&mut self, why: &str) {
        self.session = None;
        self.listener = None;
        self.say(why, true);
    }
}

/// The recording at `path` in place of a microphone: its samples at the pace
/// of a voice, and silence after them.
fn played(path: PathBuf) -> Result<Source, String> {
    const BLOCK: Duration = Duration::from_millis(20);
    let (samples, rate) = crate::peaks::mono(&path)
        .ok_or_else(|| format!("{} is no recording this can read", path.display()))?;
    let (tell, told) = std::sync::mpsc::channel();
    let (keep, kept) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let block = (rate as f32 * BLOCK.as_secs_f32()) as usize;
        let mut next = Instant::now();
        // Not zeros, which are a microphone turned off.
        let quiet = vec![1e-4; block];
        let mut blocks = samples.chunks(block.max(1)).map(<[f32]>::to_vec);
        while kept.try_recv() != Err(std::sync::mpsc::TryRecvError::Disconnected) {
            if tell
                .send(Ok(blocks.next().unwrap_or_else(|| quiet.clone())))
                .is_err()
            {
                return;
            }
            next += BLOCK;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
    Ok(Source {
        rate,
        fell_back: false,
        samples: told,
        _keep: Box::new(keep),
    })
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc::{Receiver, Sender};

    use localgpt_audio_models::dictation::Ask;

    use super::*;

    /// The listener's end of the last one started.
    pub type Played = Rc<RefCell<Option<(Receiver<Ask>, Sender<Told>)>>>;

    /// A voice whose model and microphone a test plays: `mic` opens to these
    /// blocks, or fails.
    pub fn voice(mic: Result<Vec<Vec<f32>>, &'static str>) -> (Voice, Played) {
        let played = Played::default();
        let end = played.clone();
        let hands = Hands {
            installed: Box::new(|| true),
            listener: Box::new(move |_| {
                let (listener, asked, tell) = listener::tests::played();
                *end.borrow_mut() = Some((asked, tell));
                Ok(listener)
            }),
            microphone: Box::new(move |_| {
                let mic = mic.clone();
                Box::new(move || match mic {
                    Ok(blocks) => Ok(mic::tests::hears(16_000, blocks)),
                    Err(why) => Err(why.to_string()),
                })
            }),
        };
        (Voice::new(hands, Arc::new(|| {}), None), played)
    }

    /// The listener says it.
    pub fn says(played: &Played, say: Say) {
        let played = played.borrow();
        let (_, tell) = played.as_ref().expect("a listener was started");
        tell.send(Told::Say(say)).unwrap();
    }

    /// Wait for the recording's thread to have opened it.
    pub fn until(voice: &mut Voice, done: impl Fn(&Voice) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(5);
        while !done(voice) {
            assert!(
                Instant::now() < give_up,
                "it never came: {:?}",
                voice.view()
            );
            voice.tick(Instant::now());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn listening(voice: &Voice) -> bool {
        voice.view().is_some_and(|v| v.phase == Phase::Listening)
    }

    fn tab() -> Target {
        Target::Terminal("t1".into())
    }

    #[test]
    fn a_dictation_opens_writes_its_phrases_and_ends() {
        let (mut voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        voice.start(tab());
        until(&mut voice, listening);
        assert!(voice.view().unwrap().loading);
        says(&played, Say::Ready { protocol: PROTOCOL });
        says(
            &played,
            Say::Hearing {
                id: 1,
                speech: true,
            },
        );
        let text = "Make it taller.".to_string();
        says(&played, Say::Phrase { id: 1, text });
        assert_eq!(
            voice.tick(Instant::now()),
            [(tab(), "Make it taller.".to_string())]
        );
        let view = voice.view().unwrap();
        assert!(!view.loading && view.speaking);
        voice.stop();
        assert_eq!(voice.view().unwrap().phase, Phase::Finishing);
        // The words said last come after the person stopped.
        let text = "And red.".to_string();
        says(&played, Say::Phrase { id: 1, text });
        says(&played, Say::Done { id: 1 });
        assert_eq!(voice.tick(Instant::now()).len(), 1);
        assert!(!voice.busy());
        assert!(voice.notice().is_none());
        // The listener was asked for all of it, in order.
        let end = played.borrow_mut().take().unwrap();
        let mut asked = vec![];
        while let Ok(ask) = end.0.recv_timeout(Duration::from_millis(500)) {
            asked.push(ask);
        }
        assert_eq!(
            asked.first(),
            Some(&Ask::Start {
                id: 1,
                rate: 16_000
            })
        );
        assert_eq!(asked.last(), Some(&Ask::Stop { id: 1 }));
    }

    #[test]
    fn a_cancelled_dictations_words_never_land_in_the_next() {
        let (mut voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        voice.start(tab());
        until(&mut voice, listening);
        voice.cancel();
        assert!(!voice.busy());
        voice.start(Target::Terminal("t2".into()));
        let text = "Late.".to_string();
        says(&played, Say::Phrase { id: 1, text });
        says(&played, Say::Done { id: 1 });
        assert!(voice.tick(Instant::now()).is_empty());
        assert!(voice.busy(), "the second goes on");
    }

    #[test]
    fn a_microphone_that_does_not_open_says_why() {
        let (mut voice, _played) = voice(Err("No microphone here."));
        voice.start(tab());
        until(&mut voice, |v| v.notice().is_some());
        assert!(!voice.busy());
        let notice = voice.notice().unwrap();
        assert!(notice.bad && notice.text == "No microphone here.");
    }

    #[test]
    fn a_listener_that_ends_ends_the_dictation_and_the_next_starts_another() {
        let (mut voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        voice.start(tab());
        until(&mut voice, listening);
        {
            let played = played.borrow();
            let (_, tell) = played.as_ref().unwrap();
            tell.send(Told::Ended("Error: out of memory".into()))
                .unwrap();
        }
        voice.tick(Instant::now());
        assert!(!voice.busy());
        assert_eq!(
            voice.notice().unwrap().text,
            "The speech model stopped: out of memory"
        );
        *played.borrow_mut() = None;
        voice.start(tab());
        assert!(played.borrow().is_some(), "started again");
        assert!(voice.busy() && voice.notice().is_none());
    }

    #[test]
    fn time_ends_silence_a_stuck_model_and_the_models_memory() {
        let (mut voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        voice.start(tab());
        until(&mut voice, listening);
        says(&played, Say::Ready { protocol: PROTOCOL });
        voice.tick(Instant::now());
        voice.tick(Instant::now() + SILENCE - Duration::from_secs(5));
        assert!(listening(&voice));
        voice.tick(Instant::now() + SILENCE + Duration::from_secs(1));
        assert_eq!(voice.view().unwrap().phase, Phase::Finishing);
        assert!(!voice.notice().unwrap().bad);
        voice.tick(Instant::now() + PATIENCE + Duration::from_secs(1));
        assert!(!voice.busy(), "it never finished");
        assert!(voice.notice().unwrap().bad && voice.listener.is_none());

        // The next is written, and its listener goes a while after it.
        voice.start(tab());
        until(&mut voice, listening);
        says(&played, Say::Ready { protocol: PROTOCOL });
        says(&played, Say::Done { id: 2 });
        voice.tick(Instant::now());
        assert_eq!(voice.notice().unwrap().text, "No words were heard.");
        voice.tick(Instant::now() + UNLOAD - Duration::from_secs(5));
        assert!(voice.listener.is_some());
        voice.tick(Instant::now() + UNLOAD + Duration::from_secs(1));
        assert!(voice.listener.is_none());
    }

    #[test]
    fn another_versions_listener_is_not_spoken_into() {
        let (mut voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        voice.start(tab());
        says(
            &played,
            Say::Ready {
                protocol: PROTOCOL + 1,
            },
        );
        voice.tick(Instant::now());
        assert!(!voice.busy() && voice.listener.is_none());
        assert!(voice.notice().unwrap().text.contains("another version"));
    }

    #[test]
    fn the_chosen_microphone_is_kept() {
        let dir = std::env::temp_dir().join(format!("localgpt-app-voice-{}", std::process::id()));
        let path = dir.join("app-voice.json");
        let new = || Voice::new(Hands::default(), Arc::new(|| {}), Some(path.clone()));
        assert_eq!(new().microphone(), None);
        new().choose(Some("coreaudio:desk".into()));
        assert_eq!(new().microphone(), Some("coreaudio:desk"));
        new().choose(None);
        assert_eq!(new().microphone(), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
