//! What travels: the sensor's reading on the phone, the contract's sample
//! (contract 4.1, with design 2.3's `s`), and the check's own messages.
//!
//! Inside the channel the phone says `pair` or `hello`, then `ready`,
//! `motion.samples`, and the check's `check.step`, `check.facts` and
//! `check.record`; the listener answers `remote.welcome` or `remote.denied`,
//! then `check.verdict` after each step. No message carries a key or a code
//! except `pair`'s code, which is sealed.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One CoreMotion device-motion update, as the handler hands it over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// `attitude.quaternion`.
    pub q: [f64; 4],
    /// `gravity`, in g, in the device's frame.
    pub gravity: [f64; 3],
    /// `timestamp`, seconds.
    pub t: f64,
}

/// The contract's sample, `o` form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub seq: u64,
    /// The sensor's own timestamp in milliseconds, fractional.
    pub s: f64,
    /// `[α, β, γ]`, degrees, unrounded.
    pub o: [f64; 3],
    pub abs: bool,
    pub screen: u16,
    #[serde(rename = "move", default)]
    pub mv: [f64; 3],
}

/// At most this many samples per message (contract 4.1).
pub const BATCH: usize = 10;
/// At least one message this often while samples exist.
pub const BATCH_MS: u64 = 50;

pub fn samples(batch: &[Sample]) -> Value {
    json!({"t": "motion.samples", "samples": batch})
}

pub fn hello() -> Value {
    json!({"t": "hello"})
}

pub fn pair(code: &str, name: &str) -> Value {
    json!({"t": "pair", "code": code, "name": name})
}

pub fn ready() -> Value {
    json!({"t": "ready"})
}

/// A device name the listener keeps: no control or format characters
/// that hide or reorder text, whitespace runs as one space, 40 characters.
pub fn clean_name(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c as u32,
                0xAD | 0x61C | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064
                | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F | 0x2028 | 0x2029)
    };
    let kept: String = name.chars().filter(|c| !hidden(*c)).collect();
    kept.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect()
}

/// The `t` of a message, or "".
pub fn kind(v: &Value) -> &str {
    v.get("t").and_then(Value::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_writes_the_contracts_keys() {
        let s = Sample {
            seq: 0,
            s: 10000.5,
            o: [160.0, 90.0, 0.0],
            abs: false,
            screen: 90,
            mv: [0.0, 0.0, 0.5],
        };
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(
            text,
            r#"{"seq":0,"s":10000.5,"o":[160.0,90.0,0.0],"abs":false,"screen":90,"move":[0.0,0.0,0.5]}"#
        );
        assert_eq!(serde_json::from_str::<Sample>(&text).unwrap(), s);
    }

    #[test]
    fn names_lose_what_hides_text() {
        assert_eq!(
            clean_name("  LocalGPT\u{202E} Camera \t (iPhone \u{200B}3f2a) "),
            "LocalGPT Camera (iPhone 3f2a)"
        );
        assert_eq!(clean_name(&"x".repeat(60)).len(), 40);
    }
}
