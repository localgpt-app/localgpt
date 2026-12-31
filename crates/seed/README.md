# localgpt-seed

A number, a page of settings and a small program make a whole place: the land
and what lies beyond it, buildings, plants, lamps and sounds. The same number
and text make the same place on every machine.

- **The same everywhere.** Its maths is its own (sine, powers and roots are
  computed here, not by the platform's library), whatever is counted is a whole
  number, each part of the world draws chance from a stream of its own, and a
  program stops at a fixed count of steps, never after a time.
- **Small to share.** `encode` and `decode` turn a number and a recipe into a
  code of a line, with a print of the world in it, so whoever opens it can tell
  that it came out the same.
- **Changed without moving.** Version 2 of the language has two words more: what
  stands in `apart chimney { … }` draws chance of its own, and `@612;` says from
  which number of the stream the lines after it go on, so a program can gain or
  lose a part and leave the rest where it was. A program with neither is version
  1, and so is its code.
- **Things with names.** `made` gives the place as entities of the
  [Open World Format](https://openworldformat.org) and their files: each call of
  a function in the program is one thing (`mill-village/house-3`), so a program
  run again makes the same things, changed.
- **Written by a person or an agent.** `guide()` says how, `check` in the
  command line (`localgpt world seed`) names the line that is wrong.

No engine, no I/O, no model, no network. `localgpt-world-agent` commits what it
makes, and `localgpt-gen` walks in it.

```rust
let recipe = localgpt_seed::from_number(14);
let world = localgpt_seed::build(14, &recipe);
let made = localgpt_seed::made::made(&world);
assert!(made.world.entities.len() > 20);
```
