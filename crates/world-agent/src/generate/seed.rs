//! The seed world: `localgpt-seed`'s core as a generator. Its settings are
//! the world's (land, sea, sky, plants), its program the small language an
//! agent writes, its seed the world's number.

use localgpt_seed::{Recipe, build, encode, from_number, made};
use serde_json::{Map, Value, json};

use super::{Generator, Inputs, Made, Run};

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
        "seed-world"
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

/// The code that rebuilds a seed world anywhere, as it was generated: what
/// a hand changed since is in the package, not in the code.
pub fn seed_code(run: &Run) -> Option<String> {
    let (number, recipe) = seed_recipe(run)?;
    let print = build(number, &recipe).print;
    let own = from_number(number) == recipe;
    Some(encode(number, (!own).then_some(&recipe), &print))
}
