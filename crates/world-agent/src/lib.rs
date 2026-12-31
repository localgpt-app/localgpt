//! `localgpt-world-agent` — a `.world`'s authority, and what agents reach
//! it through.
//!
//! - [`live`]: the live authority an app holds over an open package, which
//!   agents change from outside through batches of ops.
//! - [`headless`]: the same authority for scripts, CI and the terminal —
//!   the logic behind `localgpt world`.
//! - [`cells`]: the format's map cells (`ext-h3`) kept true under edits: a
//!   placed entity's integers and its transform change together.
//! - [`lint`]: what a world looks like to its cameras, in numbers, and what
//!   in it is probably a mistake — arithmetic over the document, no renderer.
//! - [`find`]: which entities a phrase like "the red chair on the left"
//!   means, resolved by rule against a view.
//! - [`inventory`]: what is in a world, grouped by what the package says
//!   each thing is, counted, with each group's own size.
//! - [`shots`]: the dialogue arithmetic — five-shot coverage of two people
//!   and the reverse of a shot — as a proposed batch of ordinary ops.
//! - [`generate`]: generators, whose run is one batch that keeps what made
//!   it, and runs again under what a hand changed since.
//! - [`next`]: how a result names the call worth making next, one way for
//!   every tool and command, and what a commit's receipt suggests.
//! - [`presentation`]: a world at a second — each entity's track, then its
//!   behaviors — the one evaluator the timed lint and Gen's canvas share.
//! - [`session`]: `.world` packages on disk and in their transport form.
//! - [`starter`]: the worlds a fresh install opens.
//! - [`agent_env`]: the environment variables that tell an agent in a shell
//!   which world is open and how to reach it.
//! - [`paths`]: the app directories and the shared asset pack, resolved by
//!   one XDG rule for every app.
//!
//! The agent-facing tool surface — the [`mcp::Tool`] trait and the MCP
//! servers that serve a tool set to any MCP client — is behind **`mcp`**
//! (**`mcp-http`** adds the HTTP transport). It is what the shim
//! (`localgpt world mcp`) and Gen's tool server stand on.
//!
//! This crate is **Bevy-free** (like `localgpt-world-types`), and it runs
//! no model: the agents come from their makers, and reach a world over MCP
//! or its API.

pub mod agent_env;
pub mod cells;
pub mod find;
pub mod generate;
pub mod headless;
pub mod inventory;
pub mod lint;
pub mod live;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod next;
pub mod paths;
pub mod presentation;
pub mod session;
pub mod shots;
pub mod starter;

pub use localgpt_seed as seed;
pub use paths::world_pack_dir;
