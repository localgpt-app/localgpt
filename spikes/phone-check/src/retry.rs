//! When the phone tries again (design 3.4 and 8.8).
//!
//! - A refused connection, a timeout, or a close that is not "handshake
//!   failed" is **no answer**: retried after 1, 2 and 4 s, then every 5 s,
//!   and after a minute without an answer the app says to paste a fresh link.
//! - A "handshake failed" close after message 1, or a message 2 that does
//!   not read, is a **strike**. Three in a row stop the retries; only the
//!   person's Retry starts them again. Nothing here deletes a key or pins a
//!   new one.

/// How one attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    Connected,
    Strike,
    NoAnswer,
}

/// What to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Try again after this many milliseconds.
    Wait(u64),
    /// Three strikes: stop until the person taps Retry.
    Stop,
    /// Connected: nothing to wait for.
    Go,
}

#[derive(Debug, Default)]
pub struct Retry {
    /// Strikes in a row.
    pub strikes: u32,
    /// Failed attempts since the last connection.
    pub failures: u32,
    /// When the first unanswered attempt since the last connection was.
    since_ms: Option<u64>,
}

pub const STRIKES: u32 = 3;
pub const STALE_MS: u64 = 60_000;

impl Retry {
    pub fn record(&mut self, attempt: Attempt, now_ms: u64) -> Next {
        match attempt {
            Attempt::Connected => {
                *self = Self::default();
                Next::Go
            }
            Attempt::Strike => {
                self.strikes += 1;
                self.failures += 1;
                self.since_ms.get_or_insert(now_ms);
                if self.strikes >= STRIKES {
                    Next::Stop
                } else {
                    Next::Wait(self.delay())
                }
            }
            Attempt::NoAnswer => {
                // A strike run is "in a row" only while every attempt strikes.
                self.strikes = 0;
                self.failures += 1;
                self.since_ms.get_or_insert(now_ms);
                Next::Wait(self.delay())
            }
        }
    }

    fn delay(&self) -> u64 {
        match self.failures {
            0 | 1 => 1000,
            2 => 2000,
            3 => 4000,
            _ => 5000,
        }
    }

    /// A minute without an answer: "paste a fresh link".
    pub fn stale(&self, now_ms: u64) -> bool {
        self.since_ms
            .is_some_and(|s| now_ms.saturating_sub(s) >= STALE_MS)
    }

    /// The person's Retry after three strikes.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_answer_backs_off_then_settles_at_five_seconds() {
        let mut r = Retry::default();
        let waits: Vec<_> = (0..6)
            .map(|i| r.record(Attempt::NoAnswer, i * 1000))
            .collect();
        assert_eq!(
            waits,
            [1000, 2000, 4000, 5000, 5000, 5000]
                .map(Next::Wait)
                .to_vec()
        );
        assert!(!r.stale(59_999));
        assert!(r.stale(60_000));
    }

    #[test]
    fn three_strikes_in_a_row_stop() {
        let mut r = Retry::default();
        assert_eq!(r.record(Attempt::Strike, 0), Next::Wait(1000));
        assert_eq!(r.record(Attempt::Strike, 1), Next::Wait(2000));
        assert_eq!(r.record(Attempt::Strike, 2), Next::Stop);
        r.reset();
        assert_eq!(r.strikes, 0);
    }

    #[test]
    fn an_unanswered_attempt_breaks_the_run() {
        let mut r = Retry::default();
        r.record(Attempt::Strike, 0);
        r.record(Attempt::Strike, 1);
        r.record(Attempt::NoAnswer, 2);
        assert_eq!(r.record(Attempt::Strike, 3), Next::Wait(5000));
        assert_eq!(r.strikes, 1);
    }

    #[test]
    fn connecting_clears_everything() {
        let mut r = Retry::default();
        r.record(Attempt::Strike, 0);
        r.record(Attempt::NoAnswer, 1);
        assert_eq!(r.record(Attempt::Connected, 2), Next::Go);
        assert_eq!((r.strikes, r.failures, r.stale(1_000_000)), (0, 0, false));
    }
}
