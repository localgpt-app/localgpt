//! `audio_speech`: the model as an agent's tool.

use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use localgpt_world_agent::mcp::{Tool, ToolSchema};
use serde_json::{Value, json};

use super::Recognizer;
use crate::catalog::SPEECH;
use crate::tools::{ToolContext, blocking};

const NAME: &str = "audio_speech";

/// The model is loaded on the first call and kept.
pub struct SpeechTool {
    context: ToolContext,
    recognizer: Arc<Mutex<Option<Recognizer>>>,
}

impl SpeechTool {
    pub fn new(context: &ToolContext) -> Self {
        Self {
            context: context.clone(),
            recognizer: Arc::default(),
        }
    }
}

#[async_trait]
impl Tool for SpeechTool {
    fn name(&self) -> &str {
        NAME
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: NAME.to_string(),
            description: "Write down what a voice says in a recording — an interview, a voice \
                 note, a narration, a line of dialogue — with punctuation, from a model on this \
                 machine. Use it to read a spoken brief, to check a recorded line against its \
                 script, or to place something at the moment a word is said. The answer is the \
                 whole text and each phrase between two pauses with its start and end in \
                 seconds; `words` adds every word's. It hears 25 European languages (Bulgarian, \
                 Croatian, Czech, Danish, Dutch, English, Estonian, Finnish, French, German, \
                 Greek, Hungarian, Italian, Latvian, Lithuanian, Maltese, Polish, Portuguese, \
                 Romanian, Russian, Slovak, Slovenian, Spanish, Swedish, Ukrainian) and tells \
                 them apart itself. It can mishear, names above all, does not say who speaks, \
                 and is not made for singing: split a song's vocals off with audio_stems first, \
                 when installed, and expect mistakes. Reads WAV, FLAC, Ogg, MP3, AAC/M4A, ALAC \
                 and AIFF, up to 20 minutes."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "description": "The recording: absolute, or relative to the world's folder (the working directory outside a world)"
                    },
                    "words": {
                        "type": "boolean",
                        "description": "Also each word with its start and end, as [word, start, end] (default false)"
                    }
                },
                "required": ["file"]
            }),
        }
    }

    fn annotations(&self) -> Option<Value> {
        Some(json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false,
        }))
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|e| anyhow!("the arguments aren't JSON: {e}"))?;
        let file = args
            .get("file")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("`file` is the recording's path"))?;
        let words = match args.get("words") {
            None | Some(Value::Null) => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| anyhow!("`words` is true or false"))?,
        };
        let input = self.context.input(file);
        let home = self.context.models.join(SPEECH.id);
        let recognizer = self.recognizer.clone();
        let transcript = blocking(move || {
            // A panic mid-run leaves nothing half-made in the model.
            let mut slot = recognizer.lock().unwrap_or_else(|e| e.into_inner());
            let recognizer = match &mut *slot {
                Some(recognizer) => recognizer,
                empty @ None => empty.insert(Recognizer::load(&home)?),
            };
            recognizer.transcribe(&input)
        })
        .await?;
        let mut answer = transcript.to_json(words);
        answer["file"] = json!(file);
        Ok(serde_json::to_string(&answer)?)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn context(dir: &Path) -> ToolContext {
        ToolContext {
            models: dir.to_path_buf(),
            base: dir.to_path_buf(),
            out: dir.to_path_buf(),
        }
    }

    #[test]
    fn the_tool_is_offered_once_the_model_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let offered = |dir: &Path| {
            crate::tools::installed(&context(dir))
                .iter()
                .any(|tool| tool.name() == NAME)
        };
        assert!(!offered(dir.path()));
        let home = dir.path().join(SPEECH.id);
        std::fs::create_dir_all(&home).unwrap();
        for file in SPEECH.files {
            let made = std::fs::File::create(home.join(file.name)).unwrap();
            made.set_len(file.bytes).unwrap();
        }
        assert!(offered(dir.path()));
    }

    #[tokio::test]
    async fn arguments_are_checked_and_a_missing_model_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let tool = SpeechTool::new(&context(dir.path()));
        for (arguments, wanted) in [
            ("not json", "JSON"),
            ("{}", "`file`"),
            (r#"{"file": "a.wav", "words": "yes"}"#, "`words`"),
        ] {
            let error = tool.execute(arguments).await.unwrap_err().to_string();
            assert!(error.contains(wanted), "{arguments}: {error}");
        }
        let error = tool.execute(r#"{"file": "a.wav"}"#).await.unwrap_err();
        assert!(
            format!("{error:#}").contains(super::super::TOKENS),
            "{error:#}"
        );
    }
}
