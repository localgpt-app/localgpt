//! Cutting speech at its pauses, by loudness alone.
//!
//! The model hears a stretch of speech whole and writes it down at the end,
//! so words can only reach the person a stretch at a time: each phrase ends
//! at a pause, is decoded then, and the silence between phrases is dropped.
//! Speech with no pause is cut at [`LONGEST_SECONDS`], at its quietest point
//! near there.
//!
//! What counts as speech is loudness over the room's own: the quietest the
//! last few seconds have been. It is arithmetic, not a second model, and it
//! errs towards hearing: a room too loud to tell apart is one long phrase,
//! which the model still writes down, only later.

use std::collections::VecDeque;

/// The longest stretch the model is given at once.
pub const LONGEST_SECONDS: f32 = 24.0;
/// A pause this long ends a phrase.
pub const PAUSE_SECONDS: f32 = 0.7;

/// The loudness is measured over frames this long.
const FRAME_SECONDS: f32 = 0.02;
/// Kept from before speech was heard, so a soft first syllable is not cut.
const LEAD_SECONDS: f32 = 0.4;
/// Kept of the pause that ended a phrase; the rest of it is dropped.
const TAIL_SECONDS: f32 = 0.3;
/// Less speech than this is a click, a key or a knock, and is dropped.
const SHORTEST_SPEECH_SECONDS: f32 = 0.12;
/// The room's loudness is the quietest of this long, in blocks.
const ROOM_SECONDS: f32 = 4.0;
const ROOM_BLOCK_SECONDS: f32 = 0.25;
/// How far back from [`LONGEST_SECONDS`] a quiet point to cut at is sought.
const CUT_SEARCH_SECONDS: f32 = 5.0;

/// Speech starts this far over the room, and holds down to the second. Low
/// on purpose: what is no speech costs a moment's work and is written down
/// as nothing, and a word taken for the room is lost.
const START_DB: f32 = 7.0;
const HOLD_DB: f32 = 4.0;
/// Under this nothing is speech, however quiet the room is.
const QUIETEST_SPEECH_DB: f32 = -64.0;
/// Until the room has been heard for a while it is taken to be no louder
/// than this, so that speech from the first moment is not taken for the room.
const ROOM_AT_FIRST_DB: f32 = -50.0;
const ROOM_KNOWN_SECONDS: f32 = 2.0;

/// A stretch of speech, and where it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    /// Seconds from the start of what was heard.
    pub start: f32,
    pub samples: Vec<f32>,
}

/// One recording's audio, cut into phrases as it arrives.
pub struct Phrases {
    rate: f32,
    frame: usize,
    /// Less than a frame, waiting for the rest of it.
    partial: Vec<f32>,
    /// The samples before speech, at most [`LEAD_SECONDS`].
    lead: VecDeque<f32>,
    /// The phrase being heard, its start and what of it was speech.
    phrase: Vec<f32>,
    phrase_start: usize,
    speech_frames: usize,
    silent_frames: usize,
    speaking: bool,
    /// Samples routed so far.
    heard: usize,
    room: Room,
}

impl Phrases {
    /// For mono audio at `rate` Hz.
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        Self {
            rate,
            frame: ((rate * FRAME_SECONDS) as usize).max(1),
            partial: Vec::new(),
            lead: VecDeque::new(),
            phrase: Vec::new(),
            phrase_start: 0,
            speech_frames: 0,
            silent_frames: 0,
            speaking: false,
            heard: 0,
            room: Room::default(),
        }
    }

    /// Whether speech is being heard now: from its first loud moment until
    /// the pause that ends the phrase.
    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// More audio; the phrases that ended in it.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Phrase> {
        let mut ended = Vec::new();
        self.partial.extend_from_slice(samples);
        let partial = std::mem::take(&mut self.partial);
        let mut frames = partial.chunks_exact(self.frame);
        for frame in &mut frames {
            self.route(frame, &mut ended);
        }
        self.partial = frames.remainder().to_vec();
        ended
    }

    /// The recording is over: the phrase still open, if any.
    pub fn finish(&mut self) -> Option<Phrase> {
        let rest = std::mem::take(&mut self.partial);
        if self.speaking {
            self.phrase.extend_from_slice(&rest);
        }
        self.heard += rest.len();
        self.lead.clear();
        self.end()
    }

    fn route(&mut self, frame: &[f32], ended: &mut Vec<Phrase>) {
        let level = decibels(frame);
        let room = self.room.hear(level);
        let start = (room + START_DB).max(QUIETEST_SPEECH_DB);
        let hold = (room + HOLD_DB).max(QUIETEST_SPEECH_DB);
        if !self.speaking && level >= start {
            self.speaking = true;
            self.speech_frames = 0;
            self.silent_frames = 0;
            self.phrase_start = self.heard - self.lead.len();
            self.phrase = self.lead.drain(..).collect();
        }
        self.heard += frame.len();
        if !self.speaking {
            self.lead.extend(frame);
            let most = (LEAD_SECONDS * self.rate) as usize;
            let over = self.lead.len().saturating_sub(most);
            self.lead.drain(..over);
            return;
        }
        self.phrase.extend_from_slice(frame);
        if level >= hold {
            self.speech_frames += 1;
            self.silent_frames = 0;
        } else {
            self.silent_frames += 1;
        }
        if self.silent_frames * self.frame >= (PAUSE_SECONDS * self.rate) as usize {
            ended.extend(self.end());
        } else if self.phrase.len() >= (LONGEST_SECONDS * self.rate) as usize {
            let at = self.quietest();
            let rest = self.phrase.split_off(at);
            ended.push(Phrase {
                start: self.phrase_start as f32 / self.rate,
                samples: std::mem::replace(&mut self.phrase, rest),
            });
            self.phrase_start += at;
        }
    }

    /// The phrase being heard is over: it, less the pause after it, unless
    /// there was too little speech in it. What was cut goes back to the lead,
    /// where the next phrase may start.
    fn end(&mut self) -> Option<Phrase> {
        if !std::mem::take(&mut self.speaking) {
            return None;
        }
        let mut samples = std::mem::take(&mut self.phrase);
        let silent = self.silent_frames * self.frame;
        let keep = (TAIL_SECONDS * self.rate) as usize;
        let cut = samples.len() - silent.saturating_sub(keep).min(samples.len());
        self.lead = samples.split_off(cut).into();
        let spoken = (self.speech_frames * self.frame) as f32 / self.rate;
        (spoken >= SHORTEST_SPEECH_SECONDS).then(|| Phrase {
            start: self.phrase_start as f32 / self.rate,
            samples,
        })
    }

    /// The middle of the quietest tenth of a second in the phrase's last
    /// [`CUT_SEARCH_SECONDS`]: between words, if there is a between.
    fn quietest(&self) -> usize {
        let window = ((0.1 * self.rate) as usize).max(1);
        let from = self
            .phrase
            .len()
            .saturating_sub((CUT_SEARCH_SECONDS * self.rate) as usize);
        (from..self.phrase.len().saturating_sub(window))
            .step_by((window / 2).max(1))
            .min_by(|&a, &b| {
                decibels(&self.phrase[a..a + window])
                    .total_cmp(&decibels(&self.phrase[b..b + window]))
            })
            .map_or(self.phrase.len(), |at| at + window / 2)
    }
}

/// How loud the room is with nobody speaking: the quietest block of the last
/// few seconds, since even fast speech leaves gaps.
#[derive(Default)]
struct Room {
    /// Each block's quietest moment, oldest first.
    blocks: VecDeque<f32>,
    block: Option<f32>,
    in_block: usize,
    frames: usize,
    /// The level, smoothed so that one soft frame is not the room.
    smooth: Option<f32>,
}

impl Room {
    /// A frame's level; the room's, as far as it is known.
    fn hear(&mut self, level: f32) -> f32 {
        let smooth = self.smooth.map_or(level, |s| s + (level - s) * 0.3);
        self.smooth = Some(smooth);
        self.block = Some(self.block.map_or(smooth, |b| b.min(smooth)));
        self.in_block += 1;
        self.frames += 1;
        if self.in_block as f32 * FRAME_SECONDS >= ROOM_BLOCK_SECONDS {
            self.blocks.extend(self.block.take());
            self.in_block = 0;
            if self.blocks.len() as f32 * ROOM_BLOCK_SECONDS > ROOM_SECONDS {
                self.blocks.pop_front();
            }
        }
        let quietest = self
            .blocks
            .iter()
            .copied()
            .chain(self.block)
            .fold(f32::INFINITY, f32::min);
        if (self.frames as f32) * FRAME_SECONDS < ROOM_KNOWN_SECONDS {
            quietest.min(ROOM_AT_FIRST_DB)
        } else {
            quietest
        }
    }
}

/// The root mean square of `samples` in dB of full scale; silence is -120.
pub fn decibels(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -120.0;
    }
    // A microphone's constant offset is not sound.
    let n = samples.len() as f32;
    let mean = samples.iter().sum::<f32>() / n;
    let power = samples.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / n;
    10.0 * power.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    /// Repeatable noise of about `db` loudness.
    fn noise(seconds: f32, db: f32, seed: u64) -> Vec<f32> {
        let mut state = seed | 1;
        // Uniform noise's RMS is its peak over the square root of three.
        let peak = 10f32.powf(db / 20.0) * 3f32.sqrt();
        (0..(seconds * RATE as f32) as usize)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                ((state >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * peak
            })
            .collect()
    }

    /// A room at `room` dB with bursts `(start, end)` at -20 dB in it.
    fn talk(seconds: f32, room: f32, bursts: &[(f32, f32)]) -> Vec<f32> {
        let mut out = noise(seconds, room, 7);
        for &(start, end) in bursts {
            let at = (start * RATE as f32) as usize;
            for (o, b) in out[at..].iter_mut().zip(noise(end - start, -20.0, 11)) {
                *o += b;
            }
        }
        out
    }

    /// Speech with no pause in it, from `start` to `end`: syllables, whose
    /// gaps are what tells a voice from a fan.
    fn syllables(out: &mut [f32], start: f32, end: f32) {
        let at = |s: f32| (s * RATE as f32) as usize;
        for (i, o) in out[at(start)..at(end)].iter_mut().enumerate() {
            let into = (i as f32 / RATE as f32) % 0.3;
            let loud = if into < 0.2 { 0.17 } else { 0.01 };
            let turn = i as f32 / RATE as f32 * 180.0 * std::f32::consts::TAU;
            *o += turn.sin() * loud;
        }
    }

    /// Fed as a microphone feeds it, in blocks that are no whole frames.
    fn cut(audio: &[f32]) -> Vec<Phrase> {
        let mut phrases = Phrases::new(RATE);
        let mut out: Vec<Phrase> = audio.chunks(441).flat_map(|c| phrases.push(c)).collect();
        out.extend(phrases.finish());
        out
    }

    fn seconds(phrase: &Phrase) -> f32 {
        phrase.samples.len() as f32 / RATE as f32
    }

    #[test]
    fn a_phrase_ends_at_a_pause_and_keeps_a_little_either_side() {
        // The gap inside the first is shorter than a pause.
        let phrases = cut(&talk(8.0, -60.0, &[(1.0, 2.0), (2.4, 3.0), (5.0, 6.0)]));
        assert_eq!(phrases.len(), 2);
        assert!(
            (phrases[0].start - 0.6).abs() < 0.05,
            "{}",
            phrases[0].start
        );
        assert!((seconds(&phrases[0]) - 2.7).abs() < 0.1);
        assert!(
            (phrases[1].start - 4.6).abs() < 0.05,
            "{}",
            phrases[1].start
        );
        assert!((seconds(&phrases[1]) - 1.7).abs() < 0.1);
    }

    #[test]
    fn phrases_come_out_as_they_end_not_at_the_end() {
        let audio = talk(4.0, -60.0, &[(0.5, 1.5)]);
        let mut phrases = Phrases::new(RATE);
        let mut at = None;
        for (i, chunk) in audio.chunks(1600).enumerate() {
            if !phrases.push(chunk).is_empty() {
                at = Some((i + 1) as f32 * 0.1);
            }
        }
        let at = at.expect("the phrase came out while listening");
        assert!((2.2..2.5).contains(&at), "at {at} s");
        assert!(phrases.finish().is_none());
    }

    #[test]
    fn speech_from_the_first_moment_is_heard_whole() {
        let phrases = cut(&talk(3.0, -60.0, &[(0.0, 1.5)]));
        assert_eq!(phrases.len(), 1);
        assert_eq!(phrases[0].start, 0.0);
        assert!(seconds(&phrases[0]) >= 1.5);
    }

    #[test]
    fn silence_a_knock_and_a_steady_room_are_no_phrase() {
        assert!(cut(&vec![0.0; RATE as usize * 3]).is_empty());
        assert!(cut(&talk(4.0, -60.0, &[(2.0, 2.06)])).is_empty());
        // A fan: heard as speech at most until the room is known.
        let fan = cut(&noise(12.0, -38.0, 3));
        assert!(fan.len() <= 1, "{}", fan.len());
        assert!(fan.iter().all(|p| p.start < ROOM_KNOWN_SECONDS));
    }

    #[test]
    fn quiet_speech_in_a_quiet_room_is_heard() {
        let mut audio = noise(4.0, -85.0, 5);
        for (o, b) in audio[RATE as usize..].iter_mut().zip(noise(1.0, -52.0, 9)) {
            *o += b;
        }
        assert_eq!(cut(&audio).len(), 1);
    }

    #[test]
    fn speech_with_no_pause_is_cut_at_a_quiet_point_and_loses_nothing() {
        // A dip too short to be a pause, a little before the longest.
        let mut audio = noise(40.0, -60.0, 7);
        syllables(&mut audio, 0.0, 21.0);
        syllables(&mut audio, 21.3, 40.0);
        let phrases = cut(&audio);
        assert_eq!(phrases.len(), 2);
        let first = seconds(&phrases[0]);
        assert!((21.0..21.3).contains(&first), "cut at {first} s");
        assert_eq!(phrases[1].start, first);
        let total: usize = phrases.iter().map(|p| p.samples.len()).sum();
        assert_eq!(total, audio.len());
    }

    #[test]
    fn an_offset_is_not_loudness() {
        assert!(decibels(&[0.25; 320]) < -100.0);
        assert!((decibels(&noise(1.0, -20.0, 1)) + 20.0).abs() < 0.5);
    }
}
