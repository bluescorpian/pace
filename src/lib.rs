//! pace: a machine-wide scheduler for heavy developer commands.
//!
//! The design is in `docs/design/spec.md`. The start decision is
//! [`decide::decide`], a pure function of the live records and a capacity
//! reading; everything else gathers its inputs and acts on its answer.

pub mod capacity;
pub mod child;
pub mod cli;
pub mod decide;
pub mod init;
pub mod msg;
pub mod paths;
pub mod record;
pub mod run;
pub mod settings;
pub mod size;
pub mod status;
pub mod store;
pub mod sys;
