//! How a result names the call worth making next, one way for every tool
//! and command.
//!
//! In a JSON result it is the key `next_steps`, always a list of strings;
//! in a text result it is the last lines, one a step, each starting
//! `Next: `. A JSON object's order carries no meaning and no position is
//! promised for the key: [`json`] writes it last where a tool writes its own
//! text, but a receipt built as a `Value` has its keys in order of name. A step is one short sentence that starts with
//! the tool or command to call and says what it gives. A result with
//! nothing useful to suggest carries neither.
//!
//! A step is text in a result and no more: nothing waits for it, reads a
//! reply to it or acts on it, and it reads the same whoever asked.

use serde::Serialize;
use serde_json::Value;

/// The key a JSON result names its next steps under.
pub const KEY: &str = "next_steps";

/// What starts each next step's line in a text result.
pub const PREFIX: &str = "Next: ";

/// The steps as a text result's closing lines.
pub fn lines(steps: &[String]) -> Vec<String> {
    steps.iter().map(|step| format!("{PREFIX}{step}")).collect()
}

/// A text result with its steps after it, a line each.
pub fn text(body: impl Into<String>, steps: &[String]) -> String {
    let mut text = body.into();
    for line in lines(steps) {
        text.push('\n');
        text.push_str(&line);
    }
    text
}

/// A JSON object with its steps last, on one line: a struct keeps its
/// fields' order and a `Value` its map's, and the steps come after. No
/// steps, no key; a body that is not an object is written as it is.
pub fn json<T: Serialize + ?Sized>(body: &T, steps: &[String]) -> String {
    if !steps.is_empty()
        && let Ok(text) = serde_json::to_string(&Last { body, steps })
    {
        return text;
    }
    serde_json::to_string(body).unwrap_or_default()
}

/// [`json`], indented.
pub fn json_pretty<T: Serialize + ?Sized>(body: &T, steps: &[String]) -> String {
    if !steps.is_empty()
        && let Ok(text) = serde_json::to_string_pretty(&Last { body, steps })
    {
        return text;
    }
    serde_json::to_string_pretty(body).unwrap_or_default()
}

/// An object's fields, then its steps. The body must not hold `next_steps`
/// itself (the key would be written twice).
#[derive(Serialize)]
struct Last<'a, T: Serialize + ?Sized> {
    #[serde(flatten)]
    body: &'a T,
    #[serde(rename = "next_steps")]
    steps: &'a [String],
}

/// The steps a result carries, whichever way it carries them: a JSON
/// object's `next_steps`, else a text's `Next: ` lines.
pub fn read(result: &str) -> Vec<String> {
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(result) {
        return object
            .get(KEY)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    result
        .lines()
        .filter_map(|line| line.strip_prefix(PREFIX))
        .map(str::to_string)
        .collect()
}

/// What a step calls: each word that is a tool's name (`gen_…`, `world_…`),
/// and each `localgpt world <command>` as that command's name. A test holds
/// every one to a registered tool or a real command.
pub fn names(step: &str) -> Vec<String> {
    let words: Vec<&str> = step
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut names = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if word.starts_with("gen_") || word.starts_with("world_") {
            names.push(word.to_string());
        }
        if *word == "localgpt"
            && words.get(i + 1) == Some(&"world")
            && let Some(command) = words.get(i + 2)
        {
            names.push(format!("localgpt world {command}"));
        }
    }
    names
}

/// Who reads a step that names one of a package's own commands: a person or
/// an agent at the command line, or an MCP client of the shim. The one place
/// a command's name is built for either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// `localgpt world lint`, `--at <id>`.
    Command,
    /// `world_lint`, its `at` argument.
    Tool,
}

impl Surface {
    /// The `localgpt world` command `command` as this surface calls it, at
    /// an entry when one is given.
    pub fn call(self, command: &str, at: Option<&str>) -> String {
        match (self, at) {
            (Self::Command, None) => format!("localgpt world {command}"),
            (Self::Command, Some(at)) => format!("localgpt world {command} --at {at}"),
            (Self::Tool, None) => format!("world_{command}"),
            (Self::Tool, Some(at)) => format!("world_{command} with at {at}"),
        }
    }
}

/// What a commit's receipt ([`crate::live::receipt`]) suggests, from what the
/// receipt holds and nothing else, so one receipt always says the same:
/// the lint, at the new tip when the commit is on a branch; then, when there
/// is no warning to read first and the window shows the commit
/// (`on_screen`), a screenshot. A proposal, or anything but a commit,
/// suggests nothing.
pub fn after_commit(receipt: &Value, surface: Surface) -> Vec<String> {
    if receipt["result"] != "committed" {
        return Vec::new();
    }
    let at = if receipt["branch"] == true {
        receipt["id"].as_str()
    } else {
        None
    };
    let mut steps = vec![format!(
        "{} checks what you built and names each problem",
        surface.call("lint", at)
    )];
    let warned = receipt["warnings"]
        .as_array()
        .is_some_and(|warnings| !warnings.is_empty());
    if !warned && receipt["on_screen"] == true {
        steps.push(format!(
            "{} shows it as the person sees it",
            surface.call("screenshot", None)
        ));
    }
    steps
}

/// What a bookmark's receipt ([`crate::live::bookmark_receipt`]) suggests:
/// going to it, while an app holds the world (`held`) to show it in, then
/// the log, which lists it beside its entry. A rename or a remove suggests
/// nothing.
pub fn after_bookmark(receipt: &Value, surface: Surface, held: bool) -> Vec<String> {
    if receipt["result"] != "bookmarked" {
        return Vec::new();
    }
    let name = receipt["name"].as_str().unwrap_or_default();
    let mut steps = Vec::new();
    if held {
        steps.push(match surface {
            Surface::Command => format!(
                "localgpt world goto --bookmark{} shows it in the window",
                shell_word(name)
            ),
            Surface::Tool => format!(
                "world_goto with bookmark {} shows it in the window",
                Value::from(name)
            ),
        });
    }
    steps.push(format!(
        "{} lists it beside its entry",
        surface.call("log", None)
    ));
    steps
}

/// `--bookmark`'s value as a POSIX shell reads back exactly `name`, after
/// the space (or the `=` a name that starts with `-` needs): in double
/// quotes while nothing in it is special there, as a person would type it;
/// else in single quotes, an apostrophe written `'\''`.
fn shell_word(name: &str) -> String {
    let sep = if name.starts_with('-') { "=" } else { " " };
    if name
        .chars()
        .any(|c| matches!(c, '"' | '$' | '`' | '\\' | '!'))
    {
        format!("{sep}'{}'", name.replace('\'', r"'\''"))
    } else {
        format!("{sep}\"{name}\"")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_go_last_in_an_object_and_none_leave_no_key() {
        let body = json!({"plan": 1, "zone": 2});
        let steps = vec!["gen_apply_blockout builds it".to_string()];
        assert_eq!(
            json(&body, &steps),
            r#"{"plan":1,"zone":2,"next_steps":["gen_apply_blockout builds it"]}"#
        );
        assert!(json_pretty(&body, &steps).trim_end().ends_with("]\n}"));
        assert_eq!(json(&body, &[]), r#"{"plan":1,"zone":2}"#);
        assert_eq!(json(&json!([1]), &steps), "[1]", "not an object: as it is");
        #[derive(Serialize)]
        struct Report {
            zone: u8,
            plan: u8,
        }
        assert_eq!(
            json(&Report { zone: 2, plan: 1 }, &steps),
            r#"{"zone":2,"plan":1,"next_steps":["gen_apply_blockout builds it"]}"#,
            "a struct's own order, then the steps"
        );
        assert_eq!(read(&json(&body, &steps)), steps);
    }

    #[test]
    fn a_text_result_ends_with_a_next_line_per_step() {
        let steps = vec!["a".to_string(), "b".to_string()];
        assert_eq!(text("Done.", &steps), "Done.\nNext: a\nNext: b");
        assert_eq!(text("Done.", &[]), "Done.");
        assert_eq!(read(&text("Done.", &steps)), steps);
    }

    #[test]
    fn a_bookmark_points_at_going_to_it_by_name_and_at_the_log() {
        let made = json!({"result": "bookmarked", "name": "before the moat", "at": "sha256:aa"});
        assert_eq!(
            after_bookmark(&made, Surface::Command, true),
            [
                "localgpt world goto --bookmark \"before the moat\" shows it in the window",
                "localgpt world log lists it beside its entry",
            ]
        );
        assert_eq!(
            after_bookmark(&made, Surface::Tool, true),
            [
                "world_goto with bookmark \"before the moat\" shows it in the window",
                "world_log lists it beside its entry",
            ]
        );
        // No window to show it in: the log alone.
        assert_eq!(
            after_bookmark(&made, Surface::Command, false),
            ["localgpt world log lists it beside its entry"]
        );
        let removed = json!({"result": "removed", "name": "before the moat"});
        assert!(after_bookmark(&removed, Surface::Command, true).is_empty());
    }

    /// What `sh` prints for `printf '%s' <word>`: the word as the shell
    /// reads it. Bounded: the shell is waited for three seconds at most.
    fn as_the_shell_reads(word: &str) -> String {
        use std::time::{Duration, Instant};
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf '%s' {word}"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "sh did not finish: {word}");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut out = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut out).unwrap();
        out
    }

    #[test]
    fn a_bookmarks_step_gives_its_name_back_to_a_shell_and_to_a_json_reader() {
        for name in [
            "the \"old\" pier",
            "$(id)",
            "`x`",
            "it's",
            "a\\b",
            // Two backslashes in a row: double quotes would halve them.
            "a\\\\b",
            // A trailing one would eat the closing double quote.
            "ends\\",
            "say 'hi' $HOME!",
            "-x",
            "before the moat",
        ] {
            let made = json!({"result": "bookmarked", "name": name});
            let step = &after_bookmark(&made, Surface::Command, true)[0];
            let word = step
                .strip_prefix("localgpt world goto --bookmark")
                .and_then(|rest| rest.strip_suffix(" shows it in the window"))
                .unwrap_or_else(|| panic!("{step}"));
            let word = word
                .strip_prefix(if name.starts_with('-') { "=" } else { " " })
                .unwrap_or_else(|| panic!("{step}"));
            assert_eq!(as_the_shell_reads(word), name, "{step}");
            let step = &after_bookmark(&made, Surface::Tool, true)[0];
            let word = step
                .strip_prefix("world_goto with bookmark ")
                .and_then(|rest| rest.strip_suffix(" shows it in the window"))
                .unwrap_or_else(|| panic!("{step}"));
            assert_eq!(
                serde_json::from_str::<String>(word).unwrap(),
                name,
                "{step}"
            );
        }
    }

    /// `!` is history expansion in an interactive shell, inside double
    /// quotes too; a non-interactive `sh` does not expand it, so it reads
    /// either form back alike, and the text itself is what is held here.
    #[test]
    fn an_exclamation_mark_goes_in_single_quotes() {
        let made = json!({"result": "bookmarked", "name": "wow!"});
        assert_eq!(
            after_bookmark(&made, Surface::Command, true)[0],
            "localgpt world goto --bookmark 'wow!' shows it in the window"
        );
    }

    #[test]
    fn a_step_names_tools_and_commands() {
        assert_eq!(
            names("gen_modify_entity or gen_delete_entity fix it"),
            ["gen_modify_entity", "gen_delete_entity"]
        );
        assert_eq!(
            names("localgpt world lint --at sha256:ab checks it"),
            ["localgpt world lint"]
        );
        assert_eq!(names("world_screenshot shows it"), ["world_screenshot"]);
    }

    fn receipt(warnings: Value, on_screen: Option<bool>, branch: bool) -> Value {
        let mut receipt = json!({"result": "committed", "revision": 3, "id": "sha256:cc",
            "parent": "sha256:bb", "branch": branch, "head": "sha256:bb", "changes": [],
            "spawned": {}, "stored": {}, "warnings": warnings});
        if let Some(on_screen) = on_screen {
            receipt["on_screen"] = json!(on_screen);
        }
        receipt
    }

    #[test]
    fn a_clean_commit_on_screen_points_at_the_lint_then_a_screenshot() {
        let clean = receipt(json!([]), Some(true), false);
        assert_eq!(
            after_commit(&clean, Surface::Command),
            [
                "localgpt world lint checks what you built and names each problem",
                "localgpt world screenshot shows it as the person sees it",
            ]
        );
        assert_eq!(
            after_commit(&clean, Surface::Tool),
            [
                "world_lint checks what you built and names each problem",
                "world_screenshot shows it as the person sees it",
            ]
        );
    }

    #[test]
    fn a_warning_or_no_window_leaves_the_lint_alone() {
        let warned = receipt(json!(["the bench it looks at is gone"]), Some(true), false);
        let lint = ["localgpt world lint checks what you built and names each problem"];
        assert_eq!(after_commit(&warned, Surface::Command), lint);
        // No app drew it (a commit with nothing open), or the window shows
        // another entry: a screenshot would not show this commit.
        assert_eq!(
            after_commit(&receipt(json!([]), None, false), Surface::Command),
            lint
        );
        assert_eq!(
            after_commit(&receipt(json!([]), Some(false), false), Surface::Command),
            lint
        );
    }

    #[test]
    fn a_branch_commit_lints_its_tip() {
        assert_eq!(
            after_commit(&receipt(json!(["x"]), Some(false), true), Surface::Command),
            ["localgpt world lint --at sha256:cc checks what you built and names each problem"]
        );
        assert_eq!(
            after_commit(&receipt(json!(["x"]), Some(false), true), Surface::Tool),
            ["world_lint with at sha256:cc checks what you built and names each problem"]
        );
    }

    #[test]
    fn a_proposal_suggests_nothing() {
        let proposed = json!({"result": "proposed", "proposal": 3, "changes": [], "warnings": []});
        assert!(after_commit(&proposed, Surface::Command).is_empty());
    }
}
