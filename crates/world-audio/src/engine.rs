//! One kira `AudioManager` playing the format's audio: ambience layers,
//! spatial emitters, and files.
//!
//! This is what replaces Gen's hand-rolled engine — a management thread owning
//! a FunDSP `Net` frontend, a cpal callback owning the backend, and `Shared`
//! atomics threaded between them — and what lets one process also play Verse's
//! soundtrack, because kira decodes files on the same mixer.
//!
//! Two things Gen did by hand are kira's job here:
//!
//! * **Distance attenuation.** Gen recomputed per-emitter volume from the
//!   listener each frame. An emitter is a *spatial* sub-track, so moving the
//!   listener or the emitter is enough.
//! * **Panning.** Gen wrapped each graph in its own pan node. Tracks pan.
//!
//! Volume is amplitude here, as everywhere else in the format, and converted to
//! kira's decibels at the edge ([`amplitude_to_db`]).
//!
//! A world's **soundtrack** — `SoundtrackDef::path`, the song a Verse world
//! performs — streams from its file on the same mixer, looping, and reports
//! its position so the scene's modulations can follow the song rather than a
//! wall clock ([`Engine::play_soundtrack`], [`Engine::soundtrack_position`]).
//!
//! An emitter whose source is a **file** streams it on its spatial track. A
//! looping one starts at the engine's clock modulo its length, on a tick of
//! that clock, so files of one length play in phase whenever each was added:
//! a song's stems, placed as four emitters, still add up to the song
//! ([`Engine::file_clock`]).
//!
//! What is heard all around comes in two kinds of **layer**: the world's own
//! ambience, replaced whole ([`Engine::set_ambience`]), and one an entity
//! holds, there while the entity is ([`Engine::hold_layer`]).

use std::collections::HashMap;
use std::path::Path;

use kira::clock::{ClockHandle, ClockSpeed};
use kira::listener::ListenerHandle;
use kira::sound::static_sound::{StaticSoundData, StaticSoundSettings};
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::sound::{FromFileError, PlaybackState};
use kira::track::{SpatialTrackBuilder, SpatialTrackHandle, TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Frame, Tween};
use localgpt_world_types as wt;
use tracing::{debug, warn};

use crate::source::{Fundsp, FundspHandle};

/// The sample rate graphs are built for. kira retunes a voice if the device
/// disagrees (see [`crate::source::FundspSound::process`]).
const GRAPH_RATE: f64 = 48_000.0;

/// Amplitude (0.0..=1.0, the format's unit) to kira's decibels. Zero and below
/// are silence rather than `-inf`, which would poison the mixer's arithmetic.
pub fn amplitude_to_db(amplitude: f32) -> Decibels {
    if amplitude <= 0.0 {
        Decibels::SILENCE
    } else {
        Decibels(20.0 * amplitude.log10())
    }
}

fn instant() -> Tween {
    Tween {
        duration: std::time::Duration::ZERO,
        ..Default::default()
    }
}

/// One playing ambience layer: its track, and the voice on it.
struct Layer {
    name: String,
    track: TrackHandle,
    /// Dropping this stops the voice, so it is held for exactly that.
    _voice: Voice,
}

/// One playing spatial emitter.
struct Emitter {
    track: SpatialTrackHandle,
    voice: Voice,
}

/// What sounds on an emitter's track, held for as long as it should.
enum Voice {
    /// Held, never read: dropping it stops the graph.
    Synth(#[allow(dead_code)] FundspHandle),
    /// A file streaming; the track going stops it.
    File(StreamingSoundHandle<FromFileError>),
}

/// The file clock's resolution: a tick a millisecond.
const CLOCK_TICKS_PER_SECOND: f64 = 1000.0;

/// How far ahead of the clock a file emitter is scheduled, so the mixer has
/// it before the tick comes: a late start would put it out of phase.
const FILE_LEAD_TICKS: u64 = 60;

/// The audio device, the mixer and everything currently sounding.
pub struct Engine {
    manager: AudioManager,
    listener: ListenerHandle,
    ambience: Vec<Layer>,
    /// The layers entities hold, beside the world's own.
    held: Vec<Layer>,
    emitters: HashMap<String, Emitter>,
    soundtrack: Option<Song>,
    /// The clock file emitters start on; `None` if the mixer had no room.
    clock: Option<ClockHandle>,
}

/// The song streaming, and what restarting it needs: a seek while paused
/// is a fresh stream from there (kira's decoder reads a seek only once its
/// buffer has room, and a paused song's buffer stays full).
struct Song {
    handle: StreamingSoundHandle<FromFileError>,
    path: std::path::PathBuf,
    amplitude: f32,
    paused: bool,
}

impl Engine {
    /// Opens the default output device. `None` when there is none — a headless
    /// CI runner, a machine with no sound card — which every caller treats as
    /// "the world is silent" rather than an error, exactly as Gen's
    /// `start_audio_engine` did.
    pub fn new() -> Option<Self> {
        let mut manager = match AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())
        {
            Ok(manager) => manager,
            Err(e) => {
                warn!("audio: no output device ({e}) — worlds will be silent");
                return None;
            }
        };
        // Emitters are spatial sub-tracks, so they need a listener even before
        // the caller has a camera to put it on.
        let listener = match manager.add_listener(
            mint::Vector3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            mint::Quaternion {
                s: 1.0,
                v: mint::Vector3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
            },
        ) {
            Ok(listener) => listener,
            Err(e) => {
                warn!("audio: no listener ({e}) — worlds will be silent");
                return None;
            }
        };
        let clock = match manager.add_clock(ClockSpeed::TicksPerSecond(CLOCK_TICKS_PER_SECOND)) {
            Ok(mut clock) => {
                clock.start();
                Some(clock)
            }
            Err(e) => {
                warn!("audio: no clock ({e}) — file emitters start out of phase");
                None
            }
        };
        Some(Self {
            manager,
            listener,
            ambience: Vec::new(),
            held: Vec::new(),
            emitters: HashMap::new(),
            soundtrack: None,
            clock,
        })
    }

    /// The mixer, for callers with their own playback layers to add — Verse's
    /// soundtrack track and its analysis tap effect, for instance. Everything
    /// this crate maps goes through the same manager, so one process has one
    /// device and one mixer no matter how many kinds of sound it plays.
    pub fn manager(&mut self) -> &mut AudioManager {
        &mut self.manager
    }

    /// Master volume, as amplitude.
    pub fn set_master_volume(&mut self, amplitude: f32) {
        self.manager
            .main_track()
            .set_volume(amplitude_to_db(amplitude), instant());
    }

    /// Where the ears are. An emitter's distance falloff follows from this.
    pub fn set_listener(&mut self, position: [f32; 3], orientation: [f32; 4]) {
        self.listener.set_position(
            mint::Vector3 {
                x: position[0],
                y: position[1],
                z: position[2],
            },
            instant(),
        );
        self.listener.set_orientation(
            mint::Quaternion {
                s: orientation[3],
                v: mint::Vector3 {
                    x: orientation[0],
                    y: orientation[1],
                    z: orientation[2],
                },
            },
            instant(),
        );
    }

    /// Replace every ambience layer. Non-synthesis sources are skipped, so a
    /// `Silence` layer is the absence of a voice rather than a silent one.
    pub fn set_ambience(&mut self, layers: &[(String, wt::AudioSource, f32)]) {
        self.ambience.clear();
        for (name, source, volume) in layers {
            if let Some(layer) = self.layer(name, source, *volume) {
                self.ambience.push(layer);
            }
        }
    }

    /// A layer heard all around, on a track of its own. A file streams, as
    /// an emitter's does.
    fn layer(&mut self, name: &str, source: &wt::AudioSource, volume: f32) -> Option<Layer> {
        let sound = self.sound("layer", name, source)?;
        let Ok(mut track) = self
            .manager
            .add_sub_track(TrackBuilder::new().volume(amplitude_to_db(volume)))
        else {
            warn!("audio: mixer is full — ambience layer {name} dropped");
            return None;
        };
        let voice = match sound {
            Sound::Synth(graph) => track
                .play(Fundsp::new(graph, GRAPH_RATE))
                .map(Voice::Synth)
                .map_err(|e| e.to_string()),
            Sound::File(data) => track
                .play(*data)
                .map(Voice::File)
                .map_err(|e| e.to_string()),
        };
        match voice {
            Ok(voice) => Some(Layer {
                name: name.to_string(),
                track,
                _voice: voice,
            }),
            Err(e) => {
                warn!("audio: ambience layer {name} would not play ({e})");
                None
            }
        }
    }

    /// Add a layer an entity holds, in place of the one it had. The world's
    /// own ambience is left as it is.
    pub fn hold_layer(&mut self, name: &str, source: &wt::AudioSource, volume: f32) -> bool {
        self.drop_layer(name);
        match self.layer(name, source, volume) {
            Some(layer) => {
                self.held.push(layer);
                true
            }
            None => false,
        }
    }

    /// Stop a layer an entity held.
    pub fn drop_layer(&mut self, name: &str) -> bool {
        let before = self.held.len();
        self.held.retain(|l| l.name != name);
        self.held.len() < before
    }

    /// The layers entities hold, in the order they came.
    pub fn held_names(&self) -> Vec<&str> {
        self.held.iter().map(|l| l.name.as_str()).collect()
    }

    /// Play a short sound once: mono `samples` at `rate`, `pan` from -1 on
    /// the left to 1 on the right.
    pub fn play_once(&mut self, samples: &[f32], rate: u32, volume: f32, pan: f32) {
        let data = StaticSoundData {
            sample_rate: rate,
            frames: samples.iter().map(|&s| Frame::new(s, s)).collect(),
            settings: StaticSoundSettings::new()
                .volume(amplitude_to_db(volume))
                .panning(pan.clamp(-1.0, 1.0)),
            slice: None,
        };
        if let Err(e) = self.manager.play(data) {
            debug!("audio: a one-shot would not play ({e})");
        }
    }

    /// The ambience layers currently sounding, in order.
    pub fn ambience_names(&self) -> Vec<&str> {
        self.ambience.iter().map(|l| l.name.as_str()).collect()
    }

    /// Volume of one ambience layer, as amplitude, the world's own or one
    /// an entity holds.
    pub fn set_ambience_volume(&mut self, name: &str, amplitude: f32) -> bool {
        self.ease_ambience_volume(name, amplitude, std::time::Duration::ZERO)
    }

    /// [`Self::set_ambience_volume`], reached over `within`.
    pub fn ease_ambience_volume(
        &mut self,
        name: &str,
        amplitude: f32,
        within: std::time::Duration,
    ) -> bool {
        let mut layers = self.ambience.iter_mut().chain(&mut self.held);
        let Some(layer) = layers.find(|l| l.name == name) else {
            return false;
        };
        let tween = Tween {
            duration: within,
            ..Default::default()
        };
        layer.track.set_volume(amplitude_to_db(amplitude), tween);
        true
    }

    /// Add a spatial emitter. `radius` is where it fades out; kira attenuates
    /// by listener distance from there, which Gen did per frame by hand.
    ///
    /// A [`wt::AudioSource::File`] streams the file at its `path` as given:
    /// the caller resolves it against the world's `assets/`. A looping file
    /// starts in phase with the engine's clock ([`Engine::file_clock`]).
    pub fn add_emitter(
        &mut self,
        name: &str,
        source: &wt::AudioSource,
        volume: f32,
        position: [f32; 3],
        radius: f32,
    ) -> bool {
        let Some(sound) = self.sound("emitter", name, source) else {
            return false;
        };
        let builder = SpatialTrackBuilder::new()
            .volume(amplitude_to_db(volume))
            .distances(kira::track::SpatialTrackDistances {
                min_distance: 1.0,
                max_distance: radius.max(1.0),
            });
        let Ok(mut track) = self.manager.add_spatial_sub_track(
            &self.listener,
            mint::Vector3 {
                x: position[0],
                y: position[1],
                z: position[2],
            },
            builder,
        ) else {
            warn!("audio: mixer is full — emitter {name} dropped");
            return false;
        };
        let voice = match sound {
            Sound::Synth(graph) => track
                .play(Fundsp::new(graph, GRAPH_RATE))
                .map(Voice::Synth)
                .map_err(|e| e.to_string()),
            Sound::File(data) => track
                .play(*data)
                .map(Voice::File)
                .map_err(|e| e.to_string()),
        };
        match voice {
            Ok(voice) => {
                self.emitters
                    .insert(name.to_string(), Emitter { track, voice });
                true
            }
            Err(e) => {
                warn!("audio: emitter {name} would not play ({e})");
                false
            }
        }
    }

    /// What a source plays; `None` for one that is silent, that nothing
    /// here can play, or a file that does not decode.
    fn sound(&self, what: &str, name: &str, source: &wt::AudioSource) -> Option<Sound> {
        match source {
            wt::AudioSource::File { path, looping } => {
                match self.file_sound(Path::new(path), *looping) {
                    Ok(data) => Some(Sound::File(Box::new(data))),
                    Err(e) => {
                        warn!("audio: {what} {name}: {e}");
                        None
                    }
                }
            }
            _ => {
                let graph = crate::graphs::build(source).map(Sound::Synth);
                if graph.is_none() {
                    debug!("audio: {what} {name} is not synthesis — skipped");
                }
                graph
            }
        }
    }

    /// A file, ready to stream on an emitter's track. A looping one is
    /// scheduled on the next tick but a few of the clock and starts where the
    /// clock will be then, modulo its length; a one-shot plays from its start,
    /// now.
    fn file_sound(
        &self,
        path: &Path,
        looping: bool,
    ) -> Result<StreamingSoundData<FromFileError>, String> {
        let data = StreamingSoundData::from_file(path)
            .map_err(|e| format!("can't decode {}: {e}", path.display()))?;
        if !looping {
            return Ok(data);
        }
        let data = data.loop_region(..);
        let length = data.duration().as_secs_f64();
        let Some(clock) = &self.clock else {
            return Ok(data);
        };
        let at = clock.time() + FILE_LEAD_TICKS;
        let phase = loop_phase(at.ticks as f64 / CLOCK_TICKS_PER_SECOND, length);
        debug!(
            "audio: {} loops ({length:.1} s), from {phase:.2} s",
            path.display()
        );
        Ok(data.start_time(at).start_position(phase))
    }

    /// Where a file emitter's stream is, in seconds; `None` for a synthesized
    /// one or no such emitter.
    pub fn emitter_file_position(&self, name: &str) -> Option<f64> {
        match &self.emitters.get(name)?.voice {
            Voice::File(handle) => Some(handle.position()),
            Voice::Synth(_) => None,
        }
    }

    /// The clock looping file emitters keep phase with, in seconds, while one
    /// is sounding; `None` when none is. Lights and motion bound to a stem
    /// follow the stems heard when the world's clock is this, modulo the
    /// song's length.
    pub fn file_clock(&self) -> Option<f32> {
        let clock = self.clock.as_ref()?;
        self.emitters
            .values()
            .any(|e| matches!(e.voice, Voice::File(_)))
            .then(|| {
                let time = clock.time();
                ((time.ticks as f64 + time.fraction) / CLOCK_TICKS_PER_SECOND) as f32
            })
    }

    /// Move an emitter. Returns false when there is no such emitter.
    pub fn set_emitter_position(&mut self, name: &str, position: [f32; 3]) -> bool {
        if let Some(emitter) = self.emitters.get_mut(name) {
            emitter.track.set_position(
                mint::Vector3 {
                    x: position[0],
                    y: position[1],
                    z: position[2],
                },
                instant(),
            );
            true
        } else {
            false
        }
    }

    /// An emitter's own volume, before distance falloff.
    pub fn set_emitter_volume(&mut self, name: &str, amplitude: f32) -> bool {
        if let Some(emitter) = self.emitters.get_mut(name) {
            emitter
                .track
                .set_volume(amplitude_to_db(amplitude), instant());
            true
        } else {
            false
        }
    }

    /// Stop and forget an emitter.
    pub fn remove_emitter(&mut self, name: &str) -> bool {
        self.emitters.remove(name).is_some()
    }

    /// The emitters currently sounding.
    pub fn emitter_names(&self) -> Vec<&str> {
        self.emitters.keys().map(String::as_str).collect()
    }

    /// Stream the world's song from `path`, looping, in place of any song
    /// already playing. Returns its decoded length in seconds.
    pub fn play_soundtrack(&mut self, path: &Path, amplitude: f32) -> Result<f32, String> {
        self.stop_soundtrack();
        let (handle, seconds) = self.stream(path, amplitude, 0.0)?;
        debug!("soundtrack: {} ({seconds:.1} s)", path.display());
        self.soundtrack = Some(Song {
            handle,
            path: path.to_path_buf(),
            amplitude,
            paused: false,
        });
        Ok(seconds)
    }

    /// The song from `path`, looping, from `start` seconds.
    fn stream(
        &mut self,
        path: &Path,
        amplitude: f32,
        start: f64,
    ) -> Result<(StreamingSoundHandle<FromFileError>, f32), String> {
        let sound = StreamingSoundData::from_file(path)
            .map_err(|e| format!("can't decode {}: {e}", path.display()))?;
        let seconds = sound.duration().as_secs_f32();
        let sound = sound
            .loop_region(..)
            .start_position(start)
            .volume(amplitude_to_db(amplitude));
        let handle = self
            .manager
            .play(sound)
            .map_err(|e| format!("can't play {}: {e}", path.display()))?;
        Ok((handle, seconds))
    }

    /// Stop the song, with a short fade.
    pub fn stop_soundtrack(&mut self) {
        if let Some(mut song) = self.soundtrack.take() {
            song.handle.stop(fade());
        }
    }

    /// Pause or resume the song where it is.
    pub fn pause_soundtrack(&mut self, paused: bool) {
        if let Some(song) = &mut self.soundtrack {
            song.paused = paused;
            if paused {
                song.handle.pause(fade());
            } else {
                song.handle.resume(fade());
            }
        }
    }

    /// Move the song to `seconds`, playing or paused: a paused song resumes
    /// from there.
    pub fn seek_soundtrack(&mut self, seconds: f32) {
        let seconds = f64::from(seconds.max(0.0));
        let Some(song) = &mut self.soundtrack else {
            return;
        };
        if !song.paused {
            song.handle.seek_to(seconds);
            return;
        }
        // A fresh stream from there, silent until it is paused, so nothing
        // of it is heard before the resume.
        let (path, amplitude) = (song.path.clone(), song.amplitude);
        match self.stream(&path, 0.0, seconds) {
            Ok((mut handle, _)) => {
                handle.pause(instant());
                handle.set_volume(amplitude_to_db(amplitude), instant());
                if let Some(mut old) = self.soundtrack.replace(Song {
                    handle,
                    path,
                    amplitude,
                    paused: true,
                }) {
                    old.handle.stop(instant());
                }
            }
            Err(e) => warn!("soundtrack: {e}"),
        }
    }

    /// The song's volume, as amplitude: `0` silences it without stopping it,
    /// so its position keeps the world's clock.
    pub fn set_soundtrack_volume(&mut self, amplitude: f32) {
        if let Some(song) = &mut self.soundtrack {
            song.amplitude = amplitude;
            song.handle.set_volume(amplitude_to_db(amplitude), fade());
        }
    }

    /// Where the song is, in seconds, while it is audibly playing; `None`
    /// when there is no song, or it is paused or stopped.
    pub fn soundtrack_position(&self) -> Option<f32> {
        let handle = &self.soundtrack.as_ref()?.handle;
        (handle.state() == PlaybackState::Playing).then(|| handle.position() as f32)
    }
}

/// What an emitter will play, before it has a track.
enum Sound {
    Synth(Box<dyn fundsp::prelude::AudioUnit>),
    File(Box<StreamingSoundData<FromFileError>>),
}

/// Where in a loop of `length` seconds a clock at `seconds` is: `0` for a
/// file with no length.
fn loop_phase(seconds: f64, length: f64) -> f64 {
    if length > 0.0 {
        seconds.rem_euclid(length)
    } else {
        0.0
    }
}

/// The fade for starting, stopping, pausing and resuming a song: long enough
/// not to click, short enough to feel immediate.
fn fade() -> Tween {
    Tween {
        duration: std::time::Duration::from_millis(250),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mono 16-bit WAV of `seconds` of silence.
    fn write_silent_wav(path: &Path, rate: u32, seconds: f32) {
        let samples = (rate as f32 * seconds) as u32;
        let data_len = samples * 2;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        std::fs::write(path, bytes).unwrap();
    }

    /// Needs an output device; skipped where there is none (CI runners).
    /// Plays at zero amplitude, so it makes no sound.
    #[test]
    fn a_soundtrack_streams_from_a_file_and_reports_where_it_is() {
        let Some(mut engine) = Engine::new() else {
            eprintln!("skipped: no audio output device");
            return;
        };
        let path = std::env::temp_dir().join(format!(
            "localgpt-world-audio-song-{}.wav",
            std::process::id()
        ));
        write_silent_wav(&path, 44_100, 2.0);

        let seconds = engine.play_soundtrack(&path, 0.0).unwrap();
        assert!((seconds - 2.0).abs() < 0.05, "decoded length {seconds}");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let position = engine.soundtrack_position().expect("playing");
        assert!(position > 0.0 && position < 2.0, "position {position}");

        engine.pause_soundtrack(true);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(engine.soundtrack_position(), None, "paused");

        // A seek while paused is where it resumes.
        engine.seek_soundtrack(1.4);
        engine.pause_soundtrack(false);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let position = engine.soundtrack_position().expect("playing again");
        assert!(
            (1.4..2.0).contains(&position),
            "resumed from the seek, at {position}"
        );

        engine.stop_soundtrack();
        assert!(
            engine
                .play_soundtrack(Path::new("/nonexistent/song.mp3"), 1.0)
                .is_err()
        );
        std::fs::remove_file(&path).ok();
    }

    /// Needs an output device; skipped where there is none. Two looping
    /// emitters of one file, added at different times, play in phase — what
    /// keeps a song's stems adding up to the song.
    #[test]
    fn looping_file_emitters_keep_phase_whenever_they_start() {
        let Some(mut engine) = Engine::new() else {
            eprintln!("skipped: no audio output device");
            return;
        };
        let path = std::env::temp_dir().join(format!(
            "localgpt-world-audio-stem-{}.wav",
            std::process::id()
        ));
        write_silent_wav(&path, 44_100, 3.0);
        let file = wt::AudioSource::File {
            path: path.to_string_lossy().into_owned(),
            looping: true,
        };
        assert_eq!(engine.file_clock(), None, "no file emitter yet");
        assert!(engine.add_emitter("drums", &file, 0.0, [0.0; 3], 10.0));
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert!(engine.add_emitter("bass", &file, 0.0, [2.0, 0.0, 0.0], 10.0));
        std::thread::sleep(std::time::Duration::from_millis(400));

        let drums = engine.emitter_file_position("drums").unwrap();
        let bass = engine.emitter_file_position("bass").unwrap();
        // Positions are read between mixer chunks, a few ms apart at most.
        assert!(
            (drums - bass).abs() < 0.02,
            "out of phase: drums at {drums:.3} s, bass at {bass:.3} s"
        );
        let clock = f64::from(engine.file_clock().expect("files are sounding"));
        assert!(
            (loop_phase(clock, 3.0) - drums).abs() < 0.05,
            "the clock ({clock:.3} s) is where the files are ({drums:.3} s)"
        );

        // A missing file is no emitter, not a panic.
        let missing = wt::AudioSource::File {
            path: "/nonexistent/stem.wav".into(),
            looping: true,
        };
        assert!(!engine.add_emitter("vocals", &missing, 0.0, [0.0; 3], 10.0));
        assert!(engine.remove_emitter("drums") && engine.remove_emitter("bass"));
        assert_eq!(engine.file_clock(), None, "no file sounds");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_loop_starts_where_the_clock_is_modulo_its_length() {
        assert_eq!(loop_phase(7.5, 3.0), 1.5);
        assert_eq!(loop_phase(2.0, 3.0), 2.0);
        assert_eq!(
            loop_phase(9.0, 0.0),
            0.0,
            "a file with no length starts at 0"
        );
    }

    #[test]
    fn amplitude_converts_to_decibels_with_silence_at_the_bottom() {
        // Unity is 0 dB, half amplitude is about -6 dB, and nothing at or below
        // zero becomes SILENCE rather than -inf, which would poison the mixer.
        assert!((amplitude_to_db(1.0).0 - 0.0).abs() < 1e-6);
        assert!((amplitude_to_db(0.5).0 + 6.0206).abs() < 1e-3);
        assert_eq!(amplitude_to_db(0.0), Decibels::SILENCE);
        assert_eq!(amplitude_to_db(-1.0), Decibels::SILENCE);
    }

    // Anything past this needs an output device, which a CI runner has not got.
    // `Engine::new` returning None there is the contract, not a failure, so the
    // device-dependent behaviour is exercised by Gen's and Verse's own runs.
    #[test]
    fn engine_either_opens_a_device_or_declines() {
        match Engine::new() {
            Some(mut engine) => {
                engine.set_master_volume(0.8);
                engine.set_ambience(&[(
                    "wind".to_string(),
                    wt::AudioSource::Wind {
                        speed: 0.4,
                        gustiness: 0.3,
                    },
                    0.5,
                )]);
                assert_eq!(engine.ambience_names(), ["wind"]);
                assert!(engine.set_ambience_volume("wind", 0.2));
                assert!(!engine.set_ambience_volume("nope", 0.2));

                assert!(engine.add_emitter(
                    "campfire",
                    &wt::AudioSource::Fire {
                        intensity: 0.6,
                        crackle: 0.7
                    },
                    0.7,
                    [1.0, 0.0, 2.0],
                    8.0,
                ));
                assert_eq!(engine.emitter_names(), ["campfire"]);
                assert!(engine.set_emitter_position("campfire", [2.0, 0.0, 2.0]));
                assert!(engine.set_emitter_volume("campfire", 0.4));
                assert!(engine.remove_emitter("campfire"));
                assert!(!engine.remove_emitter("campfire"));

                // A layer an entity holds outlives a new ambience.
                let hum = wt::AudioSource::Hum {
                    frequency: 60.0,
                    warmth: 0.5,
                };
                assert!(engine.hold_layer("air/wind", &hum, 0.0));
                assert!(engine.hold_layer("air/wind", &hum, 0.1), "in its place");
                engine.set_ambience(&[]);
                assert_eq!(engine.held_names(), ["air/wind"]);
                assert!(engine.set_ambience_volume("air/wind", 0.0));
                assert!(engine.drop_layer("air/wind"));
                assert!(!engine.drop_layer("air/wind"));

                // Silence is the absence of a voice, so it adds no layer.
                engine.set_ambience(&[("quiet".to_string(), wt::AudioSource::Silence, 1.0)]);
                assert!(engine.ambience_names().is_empty());
            }
            None => {
                // No device: the contract is that callers go silent, not that
                // they fail.
            }
        }
    }
}
