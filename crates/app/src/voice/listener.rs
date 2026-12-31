//! The other side of a dictation: a `localgpt audio listen` with the speech
//! model in it, which the window starts, speaks into and ends
//! (`localgpt_audio_models::dictation` has the lines).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use localgpt_audio_models::dictation::{Ask, Say};

/// What the listener's threads tell the window.
#[derive(Debug, PartialEq)]
pub enum Told {
    Say(Say),
    /// It ended, and the last it wrote to stderr.
    Ended(String),
}

pub struct Listener {
    /// Where a recording sends its audio.
    pub asks: Sender<Ask>,
    pub told: Receiver<Told>,
    pub started: Instant,
    /// The model is loaded.
    pub ready: bool,
    child: Child,
}

impl Listener {
    /// Start `program audio listen`; `wake` is called when it says something.
    pub fn start(program: &Path, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let mut command = Command::new(program);
        command.args(["audio", "listen"]);
        Self::spawn(command, wake)
    }

    fn spawn(mut command: Command, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let name = command.get_program().to_string_lossy().into_owned();
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{name} would not start: {e}"))?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(format!("{name} has no pipes"));
        };
        let (asks, asked) = channel::<Ask>();
        std::thread::spawn(move || {
            for ask in asked {
                let Ok(mut line) = serde_json::to_string(&ask) else {
                    continue;
                };
                line.push('\n');
                if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
            // Its stdin closes here, which ends it.
        });
        let last = std::thread::spawn(move || {
            let mut lines = VecDeque::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                tracing::debug!("audio listen: {line}");
                lines.push_back(line);
                if lines.len() > 12 {
                    lines.pop_front();
                }
            }
            Vec::from(lines).join("\n")
        });
        let (tell, told) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(say) => {
                        if tell.send(Told::Say(say)).is_err() {
                            return;
                        }
                        wake();
                    }
                    Err(e) => tracing::warn!("audio listen said {line:?}: {e}"),
                }
            }
            let _ = tell.send(Told::Ended(last.join().unwrap_or_default()));
            wake();
        });
        Ok(Self {
            asks,
            told,
            started: Instant::now(),
            ready: false,
            child,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // It holds a gigabyte and nothing of the person's: no goodbye.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The `localgpt` to start: the one beside this program (inside the bundle,
/// or in the same build), else the first on `PATH`.
pub fn program() -> Option<PathBuf> {
    let name = format!("localgpt{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(&name)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside
        .into_iter()
        .chain(std::env::split_paths(&path).map(|dir| dir.join(&name)))
        .find(|p| p.is_file())
}

/// Why a listener that ended did, for the person: a `localgpt` built without
/// the models says so at once, and one too old does not know `listen`.
pub fn why(last: &str) -> String {
    if last.contains("built without the audio models") || last.contains("unrecognized subcommand") {
        "The localgpt command beside this app can't run the speech model. Build it with \
         `cargo build -p localgpt --features audio`, or use the one inside LocalGPT.app."
            .to_string()
    } else {
        let last = last.lines().last().unwrap_or_default().trim();
        let last = last.strip_prefix("Error: ").unwrap_or(last);
        if last.is_empty() {
            "The speech model stopped. Try again.".to_string()
        } else {
            format!("The speech model stopped: {last}")
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::time::Duration;

    /// A listener played by a test: what it is asked, and what it says.
    pub fn played() -> (Listener, Receiver<Ask>, Sender<Told>) {
        let (asks, asked) = channel();
        let (tell, told) = channel();
        // Something to end, that ends by itself.
        let child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let listener = Listener {
            asks,
            told,
            started: Instant::now(),
            ready: false,
            child,
        };
        (listener, asked, tell)
    }

    #[test]
    fn a_program_that_can_not_listen_says_why() {
        // This test's own binary is no `localgpt`: it ends with an error.
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--no-such-option"]);
        let listener = Listener::spawn(command, || {}).unwrap();
        let mut told = listener.told.recv_timeout(Duration::from_secs(10));
        while matches!(told, Ok(Told::Say(_))) {
            told = listener.told.recv_timeout(Duration::from_secs(10));
        }
        let Ok(Told::Ended(last)) = told else {
            panic!("{told:?}");
        };
        assert!(why(&last).starts_with("The speech model stopped"), "{last}");
        let missing = Listener::start(Path::new("/no/such/localgpt"), || {});
        assert!(missing.is_err_and(|e| e.contains("would not start")));
    }

    #[test]
    fn why_names_the_build_that_can() {
        let without = "Error: this localgpt was built without the audio models.\n\nThey run on\n";
        assert!(why(without).contains("--features audio"));
        assert!(why("error: unrecognized subcommand 'listen'\n").contains("--features audio"));
        assert_eq!(
            why("Error: the speech model is not installed"),
            "The speech model stopped: the speech model is not installed"
        );
        assert_eq!(why(""), "The speech model stopped. Try again.");
    }
}
