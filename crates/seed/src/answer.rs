//! Reading what an agent wrote: settings, a line of dashes, a program.
//!
//! ```text
//! {"name": "Quiet well", "land": "hills", "sunHeight": 12}
//! ---
//! let y = ground(0, 0);
//! ```
//!
//! It forgives what models put around an answer (a code fence, a sentence
//! before it, a comma too many) and nothing about the answer itself.

use serde_json::{Map, Value};

use crate::lang;
use crate::recipe::Recipe;

/// A seed file: the recipe, and the number when the file names one.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub recipe: Recipe,
    pub number: Option<u32>,
}

/// Where the first object in the text begins and ends.
fn object(text: &str) -> Result<(usize, usize), String> {
    let begin = text
        .find('{')
        .ok_or("There are no settings: the file starts with one JSON object.")?;
    let (mut depth, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in text[begin..].char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((begin, begin + i + 1));
                }
            }
            _ => {}
        }
    }
    Err("The settings are cut off: their \"}\" is missing.".into())
}

/// A comma before a closing bracket is a habit, not a mistake worth a round
/// trip.
fn without_trailing_commas(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let (mut quoted, mut escaped) = (false, false);
    for (i, c) in json.char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
        } else if c == '"' {
            quoted = true;
        } else if c == ',' && json[i + 1..].trim_start().starts_with(['}', ']']) {
            continue;
        }
        out.push(c);
    }
    out
}

/// The program after the settings, without the dashes or fence around it.
fn program(rest: &str) -> String {
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("```").unwrap_or(rest).trim_start();
    let mut p = match rest.strip_prefix("---") {
        Some(r) => r.split_once('\n').map_or("", |(_, p)| p),
        None => rest,
    };
    if let Some(open) = p.find("```") {
        let inside = &p[open + 3..];
        // The fence's first line is its language.
        let inside = inside.split_once('\n').map_or("", |(_, p)| p);
        p = if p[..open].trim().is_empty() {
            inside.split("```").next().unwrap_or(inside)
        } else {
            &p[..open]
        };
    }
    p.trim().to_string()
}

/// Read a seed file or an agent's answer. The recipe comes back checked and
/// clamped, its program not yet read ([`Recipe::accept`]).
pub fn read(text: &str) -> Result<Answer, String> {
    let text = text.replace('\r', "");
    let (begin, end) = object(&text)?;
    let mut set: Map<String, Value> =
        serde_json::from_str(&without_trailing_commas(&text[begin..end]))
            .map_err(|e| format!("The settings are not JSON: {e}."))?;
    let number = match set.remove("number") {
        None | Some(Value::Null) => None,
        Some(n) => Some(
            n.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("\"number\" is a whole number from 0 to 4294967295.")?,
        ),
    };
    let rest = program(&text[end..]);
    if !rest.is_empty() {
        set.insert("program".into(), Value::String(rest));
    }
    // Which version reads it is the program's to say, not the writer's.
    set.remove("v");
    let mut recipe = Recipe::read(&set);
    recipe.version = lang::version_of(&recipe.program);
    Ok(Answer { recipe, number })
}

/// A recipe as a seed file, laid out to be read and changed.
pub fn write(recipe: &Recipe, number: u32) -> String {
    let set = recipe.describe();
    let mut out = format!("{{\n  \"number\": {number}");
    for (k, v) in &set {
        if k == "plants" || k == "v" {
            continue;
        }
        out += &format!(",\n  \"{k}\": {v}");
    }
    if let Some(Value::Array(plants)) = set.get("plants")
        && !plants.is_empty()
    {
        let rows: Vec<String> = plants.iter().map(|p| format!("    {p}")).collect();
        out += &format!(",\n  \"plants\": [\n{}\n  ]", rows.join(",\n"));
    }
    format!("{out}\n}}\n---\n{}\n", lang::pretty(&recipe.program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read_through_what_models_put_around_it() {
        let plain = "{\"name\":\"Quiet well\",\"relief\":25,}\n---\nlet y=0;";
        let fenced = "Here it is:\n```json\n{\"name\":\"Quiet well\",\"relief\":25}\n```\n---\n```js\nlet y=0;\n```\n";
        for text in [plain, fenced] {
            let a = read(text).unwrap();
            assert_eq!(a.recipe.name, "Quiet well", "{text}");
            assert_eq!(a.recipe.program, "let y=0;", "{text}");
            assert_eq!(a.recipe.set.0[crate::recipe::at::RELIEF], 25);
        }
        assert!(read("no settings").is_err());
        assert!(read("{\"name\": \"cut").is_err());
    }

    #[test]
    fn a_recipe_written_out_reads_back_the_same() {
        let recipe = crate::from_number(7).accept().unwrap();
        let text = write(&recipe, 7);
        let back = read(&text).unwrap();
        assert_eq!(back.number, Some(7));
        assert_eq!(back.recipe.accept().unwrap(), recipe, "{text}");
    }
}
