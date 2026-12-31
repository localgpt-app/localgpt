//! What was said, with NVIDIA's Parakeet TDT 0.6B v3
//! ([`crate::catalog::SPEECH`]): 25 European languages, told apart by the
//! model itself, with punctuation and capitals.
//!
//! It is the sherpa-onnx project's int8 export, three graphs of one
//! transducer. The *encoder* turns 16 kHz mono, as 128 log-mel bands every
//! 10 ms, into a frame every 80 ms. The *decoder* turns the last token
//! written into a state, and the *joiner* scores a frame against that state:
//! 8192 tokens, a blank, and how many frames to move on (0 to 4), which is
//! the "TD" in TDT. Writing is greedy, as NeMo's own default is: the best
//! token each time, so the same audio always gives the same words.
//!
//! The front end is NeMo's: a pre-emphasis of 0.97, a centred 512-point STFT
//! of a 25 ms Hann window, Slaney's mel bands, a natural log, and each band
//! brought to zero mean and unit variance over the stretch heard. That last
//! step is why the model hears a phrase whole, at its end, rather than as it
//! is spoken.
//!
//! [`phrases`] cuts a recording at its pauses into stretches the model
//! takes, and [`listen`] is the process the desktop app speaks into.

pub mod listen;
pub mod phrases;

#[cfg(feature = "mcp")]
mod tool;

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use ort::session::{Session, SessionInputValue};
use ort::value::Tensor;
use realfft::{RealFftPlanner, RealToComplex};
use serde_json::{Value, json};

use crate::decode;
use phrases::Phrases;

#[cfg(feature = "mcp")]
pub use tool::SpeechTool;

/// The rate the model hears at.
pub const SAMPLE_RATE: u32 = 16_000;
/// The model's files in its directory.
pub const ENCODER: &str = "encoder.int8.onnx";
pub const DECODER: &str = "decoder.int8.onnx";
pub const JOINER: &str = "joiner.int8.onnx";
pub const TOKENS: &str = "tokens.txt";

const MELS: usize = 128;
const N_FFT: usize = 512;
const WINDOW: usize = 400;
const HOP: usize = 160;
const PRE_EMPHASIS: f32 = 0.97;
/// Added to a band's energy before its logarithm (2^-24).
const LOG_GUARD: f32 = 5.960_464_5e-8;
/// The encoder's frames a second, as seconds a frame.
const FRAME_SECONDS: f32 = 0.08;
/// Tokens written on one frame before it moves on whatever the model says,
/// NeMo's own limit: a model that never does would write for ever.
const MOST_PER_FRAME: usize = 10;
/// Shorter audio is padded with silence to this: a word needs some room.
const SHORTEST_SECONDS: f32 = 0.5;

/// One word, with its punctuation, and when it was said.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    /// Seconds from the start of the recording.
    pub start: f32,
    pub end: f32,
}

/// A stretch of speech between two pauses.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub start: f32,
    pub end: f32,
    pub text: String,
    pub words: Vec<Word>,
}

/// What a recording says.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    /// The recording's length, in seconds.
    pub seconds: f32,
    pub phrases: Vec<Said>,
}

impl Transcript {
    /// All of it, as one text.
    pub fn text(&self) -> String {
        let texts: Vec<&str> = self.phrases.iter().map(|p| p.text.as_str()).collect();
        texts.join(" ")
    }

    /// The answer as JSON: the text, then each phrase with its times, and
    /// each word's when asked for.
    pub fn to_json(&self, words: bool) -> Value {
        let round = |s: f32| (f64::from(s) * 100.0).round() / 100.0;
        let phrases: Vec<Value> = self
            .phrases
            .iter()
            .map(|p| {
                let mut phrase = json!({
                    "start": round(p.start),
                    "end": round(p.end),
                    "text": p.text,
                });
                if words {
                    phrase["words"] = p
                        .words
                        .iter()
                        .map(|w| json!([w.text, round(w.start), round(w.end)]))
                        .collect();
                }
                phrase
            })
            .collect();
        json!({
            "seconds": round(self.seconds),
            "text": self.text(),
            "phrases": phrases,
        })
    }
}

/// What the recording at `input` says, with the model installed in
/// `model_dir`. Loads the model each time; [`Recognizer`] keeps it.
pub fn transcribe(model_dir: &Path, input: &Path) -> Result<Transcript> {
    Recognizer::load(model_dir)?.transcribe(input)
}

/// The loaded model.
pub struct Recognizer {
    front: Frontend,
    encoder: Session,
    decoder: Session,
    joiner: Session,
    tokens: Vec<String>,
}

impl Recognizer {
    /// Load the model installed in `model_dir`.
    pub fn load(model_dir: &Path) -> Result<Self> {
        let path = model_dir.join(TOKENS);
        let tokens = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))
            .and_then(|text| token_names(&text))
            .with_context(|| format!("reading the tokens in {}", path.display()))?;
        let open = |file: &str, threads: usize| -> Result<Session> {
            let path = model_dir.join(file);
            Session::builder()
                .and_then(|b| b.with_intra_threads(threads))
                // Weights packed again for the processor would be a second
                // copy of them, held as long as the model is.
                .and_then(|b| b.with_prepacking(false))
                .and_then(|b| b.commit_from_file(&path))
                .with_context(|| format!("loading {}", path.display()))
        };
        Ok(Self {
            front: Frontend::new(),
            encoder: open(ENCODER, threads())?,
            // A token at a time: too little work to share out.
            decoder: open(DECODER, 1)?,
            joiner: open(JOINER, 1)?,
            tokens,
        })
    }

    /// What an audio file says, a phrase at a time.
    pub fn transcribe(&mut self, path: &Path) -> Result<Transcript> {
        let audio = decode::read(path)?;
        let mono = decode::resample(&audio.mono(), audio.sample_rate, SAMPLE_RATE)
            .with_context(|| format!("resampling {}", path.display()))?;
        let mut cutter = Phrases::new(SAMPLE_RATE);
        let mut cut = cutter.push(&mono);
        cut.extend(cutter.finish());
        let mut phrases = Vec::new();
        for phrase in cut {
            let words = self
                .hear(&phrase.samples)
                .with_context(|| format!("transcribing {}", path.display()))?;
            phrases.extend(said(words, phrase.start));
        }
        Ok(Transcript {
            seconds: audio.seconds(),
            phrases,
        })
    }

    /// The words in one stretch of 16 kHz mono, heard whole; their times are
    /// from its start. At most about [`phrases::LONGEST_SECONDS`]: the
    /// encoder's memory grows with the square of the length.
    pub fn hear(&mut self, samples: &[f32]) -> Result<Vec<Word>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let shortest = (SHORTEST_SECONDS * SAMPLE_RATE as f32) as usize;
        let mut padded = Vec::new();
        let samples = if samples.len() < shortest {
            padded.extend_from_slice(samples);
            padded.resize(shortest, 0.0);
            &padded
        } else {
            samples
        };
        let encoded = self.encode(samples)?;
        let tokens = self.write(&encoded)?;
        Ok(self.words(&tokens))
    }

    fn encode(&mut self, samples: &[f32]) -> Result<Encoded> {
        let (mel, frames) = self.front.log_mel(samples);
        let inputs = named(
            &self.encoder,
            [
                Tensor::from_array(([1, MELS, frames], mel))?.into(),
                Tensor::from_array(([1], vec![frames as i64]))?.into(),
            ],
        )?;
        let outputs = self.encoder.run(inputs).context("running the encoder")?;
        let (shape, flat) = outputs[0]
            .try_extract_tensor::<f32>()
            .context("reading the encoder's frames")?;
        let (_, lengths) = outputs[1]
            .try_extract_tensor::<i64>()
            .context("reading the encoder's length")?;
        let &[1, width, frames] = &shape[..] else {
            bail!("the encoder gave frames of shape {shape:?}");
        };
        let (width, frames) = (width as usize, frames as usize);
        // A band after another; the joiner wants a frame after another.
        let mut by_frame = vec![0.0f32; flat.len()];
        for (band, row) in flat.chunks_exact(frames.max(1)).enumerate() {
            for (t, v) in row.iter().enumerate() {
                by_frame[t * width + band] = *v;
            }
        }
        let known = lengths.first().map_or(frames, |&n| n.max(0) as usize);
        Ok(Encoded {
            width,
            frames: frames.min(known),
            data: by_frame,
        })
    }

    /// The tokens in `encoded`, each with its frame and how many it moved on.
    fn write(&mut self, encoded: &Encoded) -> Result<Vec<Token>> {
        let blank = self.tokens.len() - 1;
        let mut state = self.decode(blank, State::default())?;
        let mut out = Vec::new();
        let (mut frame, mut here) = (0, 0);
        while frame < encoded.frames {
            let at = frame * encoded.width;
            let slice = encoded.data[at..at + encoded.width].to_vec();
            let scores = self.join(slice, encoded.width, &state)?;
            let (names, moves) = scores
                .split_at_checked(self.tokens.len())
                .filter(|(_, moves)| !moves.is_empty())
                .ok_or_else(|| anyhow!("the joiner gave {} scores", scores.len()))?;
            let (token, mut moved) = (best(names), best(moves));
            if token == blank {
                moved = moved.max(1);
            } else {
                here += 1;
                if here >= MOST_PER_FRAME {
                    moved = moved.max(1);
                }
                out.push(Token {
                    id: token,
                    frame,
                    frames: moved,
                });
                state = self.decode(token, state)?;
            }
            if moved > 0 {
                here = 0;
            }
            frame += moved;
        }
        Ok(out)
    }

    /// The decoder's state once `token` is written.
    fn decode(&mut self, token: usize, state: State) -> Result<State> {
        let shapes: Vec<Vec<usize>> = self
            .decoder
            .inputs()
            .iter()
            .skip(2)
            .map(|input| {
                // [layers, batch, width]; the batch is the one that varies.
                let dims = input.dtype().tensor_shape();
                dims.map_or_else(Vec::new, |d| d.iter().map(|&n| n.max(1) as usize).collect())
            })
            .collect();
        let [first, second] = &shapes[..] else {
            bail!("the decoder takes {} states", shapes.len());
        };
        let zeros = |shape: &[usize]| vec![0.0f32; shape.iter().product()];
        let (a, b) = state.lstm.unwrap_or_else(|| (zeros(first), zeros(second)));
        let inputs = named(
            &self.decoder,
            [
                Tensor::from_array(([1, 1], vec![token as i32]))?.into(),
                Tensor::from_array(([1], vec![1i32]))?.into(),
                Tensor::from_array((first.clone(), a))?.into(),
                Tensor::from_array((second.clone(), b))?.into(),
            ],
        )?;
        let outputs = self.decoder.run(inputs).context("running the decoder")?;
        // The outputs: the state the joiner reads, a length, and the two
        // the next token is decoded from.
        let read = |i: usize| -> Result<Vec<f32>> {
            Ok(outputs[i]
                .try_extract_tensor::<f32>()
                .context("reading the decoder's state")?
                .1
                .to_vec())
        };
        Ok(State {
            out: read(0)?,
            lstm: Some((read(2)?, read(3)?)),
        })
    }

    fn join(&mut self, frame: Vec<f32>, width: usize, state: &State) -> Result<Vec<f32>> {
        let inputs = named(
            &self.joiner,
            [
                Tensor::from_array(([1, width, 1], frame))?.into(),
                Tensor::from_array(([1, state.out.len(), 1], state.out.clone()))?.into(),
            ],
        )?;
        let outputs = self.joiner.run(inputs).context("running the joiner")?;
        let (_, scores) = outputs[0]
            .try_extract_tensor::<f32>()
            .context("reading the joiner's scores")?;
        Ok(scores.to_vec())
    }

    /// Tokens as words: `▁` starts one, and what is no text is left out.
    fn words(&self, tokens: &[Token]) -> Vec<Word> {
        let mut words: Vec<Word> = Vec::new();
        for token in tokens {
            let name = self.tokens[token.id].as_str();
            if name.starts_with('<') && name.ends_with('>') && name.len() > 2 {
                continue;
            }
            let start = token.frame as f32 * FRAME_SECONDS;
            let end = (token.frame + token.frames.max(1)) as f32 * FRAME_SECONDS;
            let (starts, piece) = match name.strip_prefix('▁') {
                Some(piece) => (true, piece),
                None => (false, name),
            };
            match words.last_mut() {
                Some(word) if !starts => {
                    word.text.push_str(piece);
                    word.end = end;
                }
                _ => words.push(Word {
                    text: piece.to_string(),
                    start,
                    end,
                }),
            }
        }
        words.retain(|w| !w.text.is_empty());
        words
    }
}

/// A phrase's words, moved to where the phrase was; nothing said, nothing.
fn said(mut words: Vec<Word>, offset: f32) -> Option<Said> {
    for word in &mut words {
        word.start += offset;
        word.end += offset;
    }
    Some(Said {
        start: words.first()?.start,
        end: words.last()?.end,
        text: text(&words),
        words,
    })
}

/// Words as they are read.
pub fn text(words: &[Word]) -> String {
    let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    words.join(" ")
}

struct Encoded {
    width: usize,
    frames: usize,
    /// `[frames][width]`.
    data: Vec<f32>,
}

struct Token {
    id: usize,
    frame: usize,
    frames: usize,
}

#[derive(Default)]
struct State {
    out: Vec<f32>,
    lstm: Option<(Vec<f32>, Vec<f32>)>,
}

/// Inputs under the names the graph gives them, in its order: the export
/// left some of them names of its own (`onnx::Slice_3`).
fn named<const N: usize>(
    session: &Session,
    values: [SessionInputValue<'static>; N],
) -> Result<Vec<(String, SessionInputValue<'static>)>> {
    let inputs = session.inputs();
    if inputs.len() != N {
        bail!("the model takes {} inputs, not {N}", inputs.len());
    }
    let names = inputs.iter().map(|i| i.name().to_string());
    Ok(names.zip(values).collect())
}

/// The highest score's place, the first of equals.
fn best(scores: &[f32]) -> usize {
    let mut best = 0;
    for (i, score) in scores.iter().enumerate() {
        if *score > scores[best] {
            best = i;
        }
    }
    best
}

/// Threads for the encoder: the fast cores, as far as a count tells them.
/// Half of a processor's logical cores are its slow ones on a Mac, and the
/// other half of the same cores on most PCs; either makes the rest wait.
fn threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    (cores / 2).max(4).min(cores).min(8)
}

/// `tokens.txt`: a name and its number a line, in order, the blank last.
fn token_names(text: &str) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (name, id) = line
            .rsplit_once(' ')
            .ok_or_else(|| anyhow!("no number on the line `{line}`"))?;
        if id.parse() != Ok(names.len()) {
            bail!("`{line}` is not number {}", names.len());
        }
        names.push(name.to_string());
    }
    if names.last().map(String::as_str) != Some("<blk>") {
        bail!("the last token is not the blank");
    }
    Ok(names)
}

/// NeMo's log-mel front end, its filters, window and FFT plan made once.
struct Frontend {
    /// `[MELS][N_FFT / 2 + 1]`, row-major.
    filters: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn RealToComplex<f32>>,
}

impl Frontend {
    fn new() -> Self {
        Self {
            filters: crate::mel::filterbank(
                SAMPLE_RATE,
                N_FFT,
                MELS,
                0.0,
                f64::from(SAMPLE_RATE) / 2.0,
            ),
            window: window(),
            fft: RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT),
        }
    }

    /// 16 kHz mono as `[MELS][frames]`, row-major, and how many frames.
    fn log_mel(&self, samples: &[f32]) -> (Vec<f32>, usize) {
        // Pre-emphasis over the whole stretch, in silence either side.
        let mut padded = vec![0.0f32; N_FFT / 2];
        padded.reserve(samples.len() + N_FFT / 2);
        let mut before = 0.0;
        for (i, &s) in samples.iter().enumerate() {
            padded.push(if i == 0 { s } else { s - PRE_EMPHASIS * before });
            before = s;
        }
        padded.resize(padded.len() + N_FFT / 2, 0.0);

        let frames = (samples.len() / HOP).max(1);
        let bins = N_FFT / 2 + 1;
        let mut input = self.fft.make_input_vec();
        let mut spectrum = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = vec![0.0f32; bins];
        let mut mel = vec![0.0f32; MELS * frames];
        for t in 0..frames {
            let slice = &padded[t * HOP..t * HOP + N_FFT];
            for ((x, sample), w) in input.iter_mut().zip(slice).zip(&self.window) {
                *x = sample * w;
            }
            // Fails only on buffers of the wrong length, which these are not.
            let _ = self
                .fft
                .process_with_scratch(&mut input, &mut spectrum, &mut scratch);
            for (p, c) in power.iter_mut().zip(&spectrum) {
                *p = c.norm_sqr();
            }
            for (band, filter) in self.filters.chunks_exact(bins).enumerate() {
                let energy: f32 = filter.iter().zip(&power).map(|(f, p)| f * p).sum();
                mel[band * frames + t] = (energy + LOG_GUARD).ln();
            }
        }
        for band in mel.chunks_exact_mut(frames) {
            normalise(band);
        }
        (mel, frames)
    }
}

/// Zero mean and unit variance (the sample's, over n - 1, as NeMo has it).
fn normalise(band: &mut [f32]) {
    let n = band.len() as f32;
    let mean = band.iter().sum::<f32>() / n;
    let spread = band.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / (n - 1.0).max(1.0);
    let deviation = spread.sqrt() + 1e-5;
    for v in band {
        *v = (*v - mean) / deviation;
    }
}

/// A symmetric 25 ms Hann window in the middle of the FFT's 512 points, as
/// `torch.stft` places a window shorter than its transform.
fn window() -> Vec<f32> {
    let mut out = vec![0.0f32; N_FFT];
    let at = (N_FFT - WINDOW) / 2;
    for (i, w) in out[at..at + WINDOW].iter_mut().enumerate() {
        let turn = std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32;
        *w = 0.5 - 0.5 * turn.cos();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_catalog_pins_the_files_this_reads() {
        let names: Vec<&str> = crate::catalog::SPEECH
            .files
            .iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, [ENCODER, DECODER, JOINER, TOKENS]);
    }

    #[test]
    fn a_band_has_no_mean_and_unit_variance() {
        let front = Frontend::new();
        let samples: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                (t * t * 2000.0 * std::f32::consts::TAU).sin() * 0.3
            })
            .collect();
        let (mel, frames) = front.log_mel(&samples);
        assert_eq!((mel.len(), frames), (MELS * 100, 100), "10 ms a frame");
        for band in mel.chunks_exact(frames) {
            let mean = band.iter().sum::<f32>() / frames as f32;
            let spread = band.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 99.0;
            assert!(mean.abs() < 1e-3, "mean {mean}");
            assert!((spread - 1.0).abs() < 1e-2, "variance {spread}");
        }
        // A rising tone: a low band peaks before a high one.
        let peak = |band: usize| best(&mel[band * frames..(band + 1) * frames]);
        assert!(peak(20) < peak(60) && peak(60) < peak(90));
    }

    #[test]
    fn a_stretch_shorter_than_a_frame_and_silence_have_no_nan() {
        for samples in [vec![0.1; 3], vec![0.0; 8000]] {
            let (mel, frames) = Frontend::new().log_mel(&samples);
            assert!(frames >= 1);
            assert!(mel.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn tokens_are_read_in_order_with_the_blank_last() {
        assert_eq!(
            token_names("<unk> 0\n▁the 1\n. 2\n<blk> 3\n").unwrap(),
            ["<unk>", "▁the", ".", "<blk>"]
        );
        assert!(token_names("a 0\nb 2\n<blk> 3\n").is_err(), "a gap");
        assert!(token_names("a 0\n").is_err(), "no blank");
        assert!(token_names("").is_err());
    }

    #[test]
    fn a_transcript_is_its_phrases() {
        let word = |text: &str, start: f32, end: f32| Word {
            text: text.into(),
            start,
            end,
        };
        let phrases = [
            said(vec![word("Hello,", 0.1, 0.5), word("you.", 0.5, 0.8)], 1.0),
            said(Vec::new(), 3.0),
            said(vec![word("Bye.", 0.0, 0.4)], 5.0),
        ];
        let transcript = Transcript {
            seconds: 6.0,
            phrases: phrases.into_iter().flatten().collect(),
        };
        assert_eq!(transcript.text(), "Hello, you. Bye.");
        assert_eq!(
            transcript.to_json(false)["phrases"][0],
            json!({"start": 1.1, "end": 1.8, "text": "Hello, you."})
        );
        assert_eq!(
            transcript.to_json(true)["phrases"][1]["words"],
            json!([["Bye.", 5.0, 5.4]])
        );
    }

    /// Words wrong between what was read and what was written: put in, left
    /// out or another. Case and punctuation do not count.
    fn wrong(read: &str, written: &str) -> (usize, usize) {
        let words = |text: &str| -> Vec<String> {
            text.to_lowercase()
                .replace('’', "'")
                .split(|c: char| !c.is_alphanumeric() && c != '\'')
                .filter(|w| !w.is_empty())
                .map(|w| match w {
                    "mr" => "mister".into(),
                    "mrs" => "missus".into(),
                    w => w.to_string(),
                })
                .collect()
        };
        let (read, written) = (words(read), words(written));
        let mut row: Vec<usize> = (0..=written.len()).collect();
        for (i, r) in read.iter().enumerate() {
            let mut corner = std::mem::replace(&mut row[0], i + 1);
            for (j, w) in written.iter().enumerate() {
                let cost = (corner + usize::from(r != w))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                corner = std::mem::replace(&mut row[j + 1], cost);
            }
        }
        (row[written.len()], read.len())
    }

    /// Hears silence and noise as nothing, and recordings of people reading
    /// as what they read: `LOCALGPT_LIBRISPEECH` names a folder of
    /// LibriSpeech's (openslr.org/12, CC BY 4.0), `.flac` files with a
    /// `.trans.txt` beside them. The first 40 are heard.
    #[test]
    #[ignore = "needs the installed speech model (localgpt audio install speech)"]
    fn the_installed_model_writes_down_what_is_read() {
        let dir = crate::models_dir().unwrap().join(crate::catalog::SPEECH.id);
        let mut recognizer = Recognizer::load(&dir).unwrap();
        for quiet in [0.0, 0.02] {
            let mut state = 1u32;
            let noise: Vec<f32> = (0..SAMPLE_RATE * 3)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * quiet
                })
                .collect();
            assert_eq!(recognizer.hear(&noise).unwrap(), [], "noise at {quiet}");
        }
        let Some(root) = std::env::var_os("LOCALGPT_LIBRISPEECH").map(PathBuf::from) else {
            println!("LOCALGPT_LIBRISPEECH is not set: no speech is heard");
            return;
        };
        let mut read = Vec::new();
        let mut folders = vec![root];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.to_string_lossy().ends_with(".trans.txt") {
                    for line in std::fs::read_to_string(&path).unwrap().lines() {
                        let (id, text) = line.split_once(' ').unwrap();
                        read.push((folder.join(format!("{id}.flac")), text.to_string()));
                    }
                }
            }
        }
        read.retain(|(path, _)| path.is_file());
        read.sort();
        let (mut errors, mut words, mut seconds) = (0, 0, 0.0);
        let started = std::time::Instant::now();
        for (path, text) in read.iter().take(40) {
            let transcript = recognizer.transcribe(path).unwrap();
            let (e, n) = wrong(text, &transcript.text());
            if e > 0 {
                println!("{e} wrong\n  {text}\n  {}", transcript.text());
            }
            errors += e;
            words += n;
            seconds += transcript.seconds;
        }
        assert!(words > 0, "no recordings under LOCALGPT_LIBRISPEECH");
        let rate = errors as f32 / words as f32;
        println!(
            "{errors} of {words} words wrong ({:.1}%), {seconds:.0} s heard in {:.1} s",
            rate * 100.0,
            started.elapsed().as_secs_f32()
        );
        assert!(rate < 0.08, "{errors} of {words} words are wrong");
    }
}
