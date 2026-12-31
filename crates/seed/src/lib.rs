//! Seed worlds: a number and a small recipe become a whole place, the same
//! one every time and everywhere.
//!
//! An agent, or a person, writes the recipe: some settings, and a program in
//! a little language of this crate's own ([`lang`]). [`world::build`] turns
//! it and a number into heights, pieces, plants and lamps, all whole
//! numbers; another number makes a variation of the same place with nobody
//! writing anything. [`code`] is that world as a line of letters, which
//! rebuilds it on any machine, checked by a fingerprint.
//!
//! No model runs here and nothing is fetched: what a model writes comes in
//! as text, and is read as a stranger's would be.

pub mod answer;
pub mod code;
pub mod ears;
pub mod glb;
pub mod guide;
pub mod land;
pub mod lang;
pub mod look;
pub mod made;
pub mod maths;
pub mod places;
pub mod recipe;
pub mod run;
pub mod site;
pub mod soup;
pub mod steps;
pub mod tune;
pub mod walk;
pub mod world;

pub use code::{Code, decode, encode};
pub use guide::guide;
pub use lang::Oops;
pub use places::from_number;
pub use recipe::Recipe;
pub use world::{VERSION, World, build};
