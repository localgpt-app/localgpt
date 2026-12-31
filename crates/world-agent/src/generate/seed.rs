//! The seed world: `localgpt-seed`'s core as a generator. Its settings are
//! the world's (land, sea, sky, plants), its program the small language an
//! agent writes, its seed the world's number.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;

use localgpt_seed::{Recipe, World, answer, build, decode, encode, from_number, made};
use serde_json::{Map, Value, json};

use super::{Generator, Inputs, Made, Run};
use crate::headless::{self, Command};

pub struct SeedWorld;

pub static SEED_WORLD: SeedWorld = SeedWorld;

/// The settings and program as the core reads them.
fn recipe(inputs: &Inputs) -> Recipe {
    let mut raw = inputs.params.clone();
    raw.insert(
        "program".into(),
        json!(inputs.program.as_deref().unwrap_or_default()),
    );
    Recipe::read(&raw)
}

fn number(inputs: &Inputs) -> Result<u32, String> {
    u32::try_from(inputs.seed).map_err(|_| format!("a seed world's number is at most {}", u32::MAX))
}

impl Generator for SeedWorld {
    fn name(&self) -> &'static str {
        "localgpt-seed-world"
    }

    fn version(&self) -> u32 {
        localgpt_seed::VERSION
    }

    /// Settings nobody gave are the number's own place and building; given
    /// ones are checked and the rest filled in.
    fn read(&self, inputs: Inputs) -> Result<Inputs, String> {
        let n = number(&inputs)?;
        let recipe = if inputs.params.is_empty() && inputs.program.is_none() {
            from_number(n)
        } else {
            recipe(&inputs)
                .accept()
                .map_err(|oops| format!("the program doesn't read: {oops}"))?
        };
        Ok(as_inputs(n, &recipe))
    }

    fn make(&self, inputs: &Inputs) -> Result<Made, String> {
        let world = build(number(inputs)?, &recipe(inputs));
        let notes = world
            .notes
            .iter()
            .map(|n| {
                format!(
                    "the program stopped: {}. What stands is what it had made by then",
                    n.oops.text
                )
            })
            .collect();
        let made = made::made(&world);
        Ok(Made {
            world: made.world,
            files: made.files,
            notes,
        })
    }
}

/// A recipe and a number as a run's inputs.
fn as_inputs(number: u32, recipe: &Recipe) -> Inputs {
    Inputs {
        seed: u64::from(number),
        params: recipe.describe(),
        program: Some(recipe.program.clone()),
    }
}

/// The batch that runs a recipe at a number: what `/ops` and `submit` take.
pub fn seed_run(number: u32, recipe: &Recipe, fresh: bool) -> Map<String, Value> {
    let inputs = as_inputs(number, recipe);
    let mut run = Map::from_iter([
        ("generator".to_string(), json!(SEED_WORLD.name())),
        ("seed".into(), json!(inputs.seed)),
        ("params".into(), Value::Object(inputs.params)),
        ("program".into(), json!(inputs.program)),
    ]);
    if fresh {
        run.insert("fresh".into(), json!(true));
    }
    run
}

/// The recipe a run was made from, and its number; `None` for another
/// generator's run.
pub fn seed_recipe(run: &Run) -> Option<(u32, Recipe)> {
    (run.generator == SEED_WORLD.name())
        .then(|| Some((number(&run.inputs).ok()?, recipe(&run.inputs))))
        .flatten()
}

/// Whether a recipe is the number's own, so that a code needs to hold no
/// more than the number: its program written in full or squeezed.
fn is_own(number: u32, recipe: &Recipe) -> bool {
    let own = from_number(number);
    own == *recipe || own.accept().is_ok_and(|own| own == *recipe)
}

/// The code that rebuilds a seed world anywhere, as it was generated: what
/// a hand changed since is in the package, not in the code.
pub fn seed_code(run: &Run) -> Option<String> {
    let (number, recipe) = seed_recipe(run)?;
    let print = build(number, &recipe).print;
    let own = is_own(number, &recipe);
    Some(encode(number, (!own).then_some(&recipe), &print))
}

/// A number for a new variation. Which one is chance's; what it makes is not.
pub fn new_number() -> u32 {
    // The standard library's own source of chance: a hasher's random keys.
    let drawn = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    // Seven digits: enough to say out loud.
    (drawn % 9_000_000) as u32 + 1_000_000
}

/// What someone asks of a seed world. Nothing given is the standing world
/// again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeedAsk {
    /// A seed file's text (settings, `---`, program), a share code, or a
    /// number.
    pub what: Option<String>,
    pub number: Option<u32>,
    /// Settings, or numbers the program names at its top, to change.
    pub set: Vec<(String, String)>,
    /// Put a new world in the standing one's place, hand edits and all.
    pub fresh: bool,
    /// Take a program that stops partway: what it made by then stands.
    pub anyway: bool,
}

impl SeedAsk {
    /// Ask for one change: a setting, a number the program names at its
    /// top, or the world's `number`.
    pub fn change(&mut self, name: &str, value: &str) -> Result<(), String> {
        let (name, value) = (name.trim(), value.trim());
        if name == "number" {
            let number = value
                .parse()
                .map_err(|_| format!("\"number\" is a whole number from 0 to {}", u32::MAX))?;
            self.number = Some(number);
        } else {
            self.set.push((name.to_string(), value.to_string()));
        }
        Ok(())
    }
}

/// An ask worked out: the run to commit, and what it makes.
pub struct SeedWork {
    /// The batch's `run`.
    pub run: Map<String, Value>,
    pub name: String,
    pub number: u32,
    /// The code that rebuilds it.
    pub code: String,
    /// The world, in a line for a person or an agent.
    pub line: String,
    pub notes: Vec<String>,
}

/// Work an ask out against the seed world that stands, building it once to
/// see that it does. An error is what to fix, in the lines of the text as it
/// was given.
pub fn seed_ask(standing: Option<&Run>, ask: &SeedAsk) -> Result<SeedWork, String> {
    let now = standing.and_then(seed_recipe);
    let mut notes = Vec::new();
    let mut print = None;
    let was = now.as_ref().filter(|_| !ask.fresh).map(|(n, _)| *n);
    let (number, mut recipe) = match ask.what.as_deref().map(str::trim) {
        None => {
            let (n, recipe) =
                now.ok_or("no seed world stands here yet: give a seed file, a code or a number")?;
            (ask.number.unwrap_or(n), recipe)
        }
        Some(what) if what.starts_with('{') || what.contains("---") => {
            let read = answer::read(what)?;
            let number = ask.number.or(read.number).or(was);
            (number.unwrap_or_else(new_number), read.recipe)
        }
        Some(what) => match what.parse::<u32>() {
            Ok(n) => (n, from_number(n)),
            Err(_) => {
                let code = decode(what)?;
                let recipe = code.recipe.unwrap_or_else(|| from_number(code.number));
                print = ask.number.is_none().then_some(code.print);
                (ask.number.unwrap_or(code.number), recipe)
            }
        },
    };
    for (name, value) in &ask.set {
        recipe = recipe.with(name, value)?;
        print = None;
    }
    // Built as it was written, so what goes wrong is said in its own lines.
    let world = build(number, &recipe);
    if let Some(note) = world.notes.first() {
        let shared = print.is_some();
        if note.stage == "read" || !(ask.anyway || shared) {
            return Err(note.oops.to_string());
        }
        notes.push(format!(
            "the program stopped there: {}. What stands is what it had made by then",
            note.oops
        ));
    }
    if print.is_some_and(|p| p != world.print) {
        notes
            .push("this code's world came out differently here than where it was made".to_string());
    }
    let recipe = recipe.accept().map_err(|oops| oops.to_string())?;
    let own = is_own(number, &recipe);
    Ok(SeedWork {
        run: seed_run(number, &recipe, ask.fresh),
        name: recipe.name.clone(),
        number,
        code: encode(number, (!own).then_some(&recipe), &world.print),
        line: line_of(&world),
        notes,
    })
}

/// A new package at `dir`, holding the seed world asked for: for a program
/// that opens it next. The folder must not be there yet.
pub fn seed_package(
    dir: &Path,
    ask: &SeedAsk,
    author: &str,
    message: &str,
) -> Result<SeedWork, String> {
    // Worked out first: a program with a mistake in it leaves no folder.
    let work = seed_ask(None, ask)?;
    if dir.exists() {
        return Err(format!("{} is there already", dir.display()));
    }
    let run = |command| headless::run(dir, command).map_err(|e| e.to_string());
    run(Command::Init { git: false })?;
    run(Command::Submit {
        batch: json!({ "run": work.run, "message": message }),
        author: author.to_string(),
        message: None,
        at: None,
    })?;
    Ok(work)
}

/// A world in a line: `Mill village, number 7: 42 shapes (3 house, well), 120
/// plants, 3 lamps`.
fn line_of(w: &World) -> String {
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for name in made::group_names(w).into_iter().flatten() {
        let kind = name
            .rsplit_once('-')
            .filter(|(_, n)| n.bytes().all(|b| b.is_ascii_digit()))
            .map_or(name.as_str(), |(kind, _)| kind);
        *kinds.entry(kind.to_string()).or_default() += 1;
    }
    let things: Vec<String> = kinds
        .into_iter()
        .map(|(kind, n)| match n {
            1 => kind,
            n => format!("{n} {kind}"),
        })
        .collect();
    let things = if things.is_empty() {
        String::new()
    } else {
        format!(" ({})", things.join(", "))
    };
    format!(
        "{}, number {}: {} shapes{things}, {} plants, {} lamps",
        w.recipe.name,
        w.number,
        w.parts.len(),
        w.plants.len(),
        w.lamps.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_alone_is_a_short_code_that_opens_as_the_same_world() {
        let ask = |what: &str| SeedAsk {
            what: Some(what.to_string()),
            ..Default::default()
        };
        for number in ["14", "2", "19"] {
            let made = seed_ask(None, &ask(number)).unwrap();
            assert!(made.code.len() < 32, "{}", made.code);
            let opened = seed_ask(None, &ask(&made.code)).unwrap();
            assert_eq!(opened.run, made.run);
            assert_eq!(opened.code, made.code);
            assert!(opened.notes.is_empty(), "{:?}", opened.notes);
        }
        // A code of version 2, whose program has a word version 1 has not:
        // its record says so, and gives the same code back.
        let text = "{\"name\": \"Two\"}\n---\nlet n=3;for(let i=0;i<n;i++)box(rnd(-20,20),0,0,1,1,1);\
                    apart chimney{ball(rnd(9),20,0,1)}";
        let made = seed_ask(None, &ask(text)).unwrap();
        assert!(made.code.starts_with("w2-"), "{}", made.code);
        assert_eq!(made.run["params"]["v"], 2);
        let opened = seed_ask(None, &ask(&made.code)).unwrap();
        assert_eq!((&opened.run, &opened.code), (&made.run, &made.code));
        // One thing changed, and the code carries the recipe.
        let set = SeedAsk {
            set: vec![("relief".into(), "9".into())],
            ..ask("14")
        };
        let made = seed_ask(None, &set).unwrap();
        assert!(made.code.len() > 200);
        assert_eq!(seed_ask(None, &ask(&made.code)).unwrap().run, made.run);
    }
}
