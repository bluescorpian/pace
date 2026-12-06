//! pace: a machine-wide scheduler for heavy developer commands.
//!
//! The design and its reasons are in `docs/design/README.md`. The start decision is
//! [`decide::decide`], a pure function of the live records and a memory and
//! CPU reading ([`cpu`]) that takes waiters in the order [`order`] gives, followed by
//! [`guard::check`]; what a job is expected to need, how long it is expected
//! to run and how long it may run come from [`estimate`], pure functions of
//! its recorded runs. Everything else gathers their inputs and acts on their answers.

pub mod bump;
pub mod capacity;
pub mod child;
pub mod cli;
pub mod cpu;
pub mod decide;
pub mod duration;
pub mod estimate;
pub mod guard;
pub mod history;
pub mod identity;
pub mod init;
pub mod json;
pub mod measure;
pub mod msg;
pub mod order;
pub mod paths;
pub mod priority;
pub mod record;
pub mod run;
pub mod settings;
pub mod setup;
pub mod size;
pub mod status;
pub mod store;
pub mod sys;
pub mod why;
