//! The line between the desktop app and the `localgpt audio listen` it
//! speaks into: what each side says, a line of JSON at a time.
//!
//! The window records the microphone and links no model runtime; the model
//! runs in that other process (`crate::speech::listen`), which the app starts
//! when a person first dictates and ends when they have not for a while, so
//! the model's memory is held only then. The audio goes from one to the
//! other through a pipe and is written nowhere.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// Changed when either side would misread the other's lines.
pub const PROTOCOL: u32 = 1;

/// What the app asks. `id` is the dictation's, new for each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// A dictation begins; its audio will be mono at `rate` Hz.
    Start { id: u64, rate: u32 },
    /// More of it: [`encode`]d samples.
    Audio { id: u64, pcm: String },
    /// It is over: write down what is left, then say [`Say::Done`].
    Stop { id: u64 },
    /// It is not wanted: drop what is left, then say [`Say::Done`].
    Cancel { id: u64 },
}

/// What the listener says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum Say {
    /// The model is loaded. Audio sent before is kept and heard now.
    Ready { protocol: u32 },
    /// Whether speech is being heard, each time that changes.
    Hearing { id: u64, speech: bool },
    /// A phrase ended and this is what it said.
    Phrase { id: u64, text: String },
    /// Nothing more of this dictation will come.
    Done { id: u64 },
    /// Something failed: a dictation, or with no `id` the listener itself.
    Failed { id: Option<u64>, why: String },
}

/// Samples as a line can carry them: 16-bit little-endian, in base64.
pub fn encode(samples: &[f32]) -> String {
    let bytes: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
        .collect();
    STANDARD.encode(bytes)
}

/// The samples in `pcm`, or nothing when it is not [`encode`]'s.
pub fn decode(pcm: &str) -> Option<Vec<f32>> {
    let bytes = STANDARD.decode(pcm).ok()?;
    let (samples, rest) = bytes.as_chunks::<2>();
    rest.is_empty().then(|| {
        samples
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32767.0)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_survive_the_line() {
        let samples = [0.0, 0.5, -0.5, 1.0, -1.0, 3.0];
        let back = decode(&encode(&samples)).unwrap();
        for (s, b) in samples.iter().zip(&back) {
            assert!((s.clamp(-1.0, 1.0) - b).abs() < 1e-4, "{s} came back {b}");
        }
        assert_eq!(decode("AAA="), Some(vec![0.0]));
        assert_eq!(decode("AA=="), None, "half a sample");
        assert_eq!(decode("not base64"), None);
    }

    /// The two sides are two binaries, and may be two versions: the lines are
    /// what they share, so a change to one is a change to [`PROTOCOL`].
    #[test]
    fn the_lines_are_these() {
        let ask = |a: &Ask| serde_json::to_string(a).unwrap();
        assert_eq!(
            ask(&Ask::Start { id: 1, rate: 48000 }),
            r#"{"ask":"start","id":1,"rate":48000}"#
        );
        assert_eq!(ask(&Ask::Stop { id: 1 }), r#"{"ask":"stop","id":1}"#);
        let say = |s: &Say| serde_json::to_string(s).unwrap();
        assert_eq!(
            say(&Say::Ready { protocol: PROTOCOL }),
            r#"{"say":"ready","protocol":1}"#
        );
        assert_eq!(
            say(&Say::Phrase {
                id: 1,
                text: "Hello.".into()
            }),
            r#"{"say":"phrase","id":1,"text":"Hello."}"#
        );
        assert_eq!(
            serde_json::from_str::<Say>(r#"{"say":"failed","id":null,"why":"no model"}"#).unwrap(),
            Say::Failed {
                id: None,
                why: "no model".into()
            }
        );
    }
}
