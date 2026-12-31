//! A code made on the Seed worlds web page is the same world here, and the
//! other way round. `web_page.json` is what the page's core (in JavaScript)
//! made of the same numbers and programs: whole worlds stand in it as their
//! fingerprints, which cover every number in them.
//!
//! A difference here is a bug here: the codes are out in the world, and
//! versions 1 and 2 never change.

use localgpt_seed::{Recipe, answer, build, decode, encode, from_number, lang};
use serde_json::Value;

fn page() -> Value {
    serde_json::from_str(include_str!("web_page.json")).unwrap()
}

fn list(v: &Value) -> &Vec<Value> {
    v.as_array().unwrap()
}

fn number(v: &Value) -> u32 {
    v.as_u64().unwrap() as u32
}

#[test]
fn a_number_is_the_same_world() {
    let page = page();
    for c in list(&page["numbers"]).iter().chain(list(&page["checks"])) {
        let n = number(&c[0]);
        assert_eq!(build(n, &from_number(n)).print, c[1], "world {n}");
    }
}

#[test]
fn an_agents_answer_is_the_same_world_and_the_same_code() {
    for c in list(&page()["answers"]) {
        let recipe = answer::read(c["answer"].as_str().unwrap()).unwrap().recipe;
        let recipe = recipe.accept().unwrap();
        for w in list(&c["worlds"]) {
            let n = number(&w[0]);
            let world = build(n, &recipe);
            assert_eq!(world.steps, w[1], "{} at {n}", recipe.name);
            assert_eq!(world.notes, []);
            assert_eq!(encode(n, Some(&recipe), &world.print), w[2]);
        }
    }
}

#[test]
fn a_shared_code_opens_as_the_world_it_was_made_from() {
    for code in list(&page()["codes"]) {
        let code = code.as_str().unwrap();
        let read = decode(&format!("look: https://a.example/#{code} !")).unwrap();
        assert_eq!(read.text, code);
        let recipe = read.recipe.unwrap();
        let world = build(read.number, &recipe);
        assert_eq!(world.print, read.print, "{}", recipe.name);
        assert_eq!(encode(read.number, Some(&recipe), &world.print), code);
    }
}

/// Version 2: worlds changed in words on the page, which marks where in the
/// stream of random numbers each part goes on so that the rest stays, and
/// programs that use its two words wherever they may stand.
#[test]
fn a_changed_worlds_code_opens_as_the_same_world() {
    for c in list(&page()["second"]) {
        let code = c["code"].as_str().unwrap();
        let read = decode(code).unwrap();
        let recipe = read.recipe.unwrap();
        assert_eq!(recipe.version, 2);
        let world = build(read.number, &recipe);
        assert_eq!(world.print, read.print, "{}", recipe.name);
        assert_eq!(world.steps, c["steps"], "{}", recipe.name);
        assert_eq!(world.notes.len() as u64, c["notes"], "{}", recipe.name);
        assert_eq!(encode(read.number, Some(&recipe), &world.print), code);
        // Written out as a file, and read again without a word on versions.
        let file = answer::write(&recipe, read.number);
        let back = answer::read(&file).unwrap().recipe.accept().unwrap();
        assert_eq!(back, recipe, "{file}");
    }
}

#[test]
fn a_program_reads_or_is_refused_in_the_same_words() {
    for c in list(&page()["words"]) {
        let program = c[0].as_str().unwrap();
        for version in [1, 2] {
            let read = lang::squeeze(program, version)
                .unwrap_or_else(|e| format!("! {} {}", e.line, e.text));
            assert_eq!(read, c[version as usize], "{program} in version {version}");
        }
    }
}

/// Programs that try to run for ever, to hold everything there is, or to
/// divide by nothing; and programs of random pieces. Each stops where the
/// page stops, with the same words, on the same world.
#[test]
fn a_hostile_program_stops_at_the_same_place() {
    for c in list(&page()["programs"]) {
        let raw = Recipe::read(c["raw"].as_object().unwrap());
        let recipe = if c["squeezed"] == true {
            raw.accept().unwrap()
        } else {
            raw
        };
        let world = build(number(&c["number"]), &recipe);
        let notes: Vec<String> = world
            .notes
            .iter()
            .map(|n| format!("{} {} {}", n.stage, n.oops.line, n.oops.text))
            .collect();
        assert_eq!(Value::from(notes), c["notes"], "{}", recipe.name);
        assert_eq!(world.steps, c["steps"], "{}", recipe.name);
        assert_eq!(
            world.print, c["print"],
            "{}: {}",
            recipe.name, recipe.program
        );
    }
}
