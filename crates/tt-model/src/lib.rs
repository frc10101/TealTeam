//! The model, the M in MVC: what TealTeam's data is, and the rules about it.
//!
//! What an event, team, match, user or season form is; how a form is read and
//! scored; how teams are ranked, compared and graphed; how review, assignments
//! and the pick list work. `tt-storage` keeps this data, `tt-templates` (the
//! view) shows it, and `tt-web` (the controller) ties a request to both.
//!
//! Everything in this crate is a value transformation: no database, no HTTP, no
//! filesystem, no wall clock. Functions that need the current time take it as a
//! parameter. That is what makes it easy to test. Code that needs a database,
//! the network or the clock belongs in another crate.

pub mod age;
pub mod assignments;
pub mod coach;
pub mod compare;
pub mod error;
pub mod form;
pub mod graph;
pub mod link;
pub mod matches;
pub mod notes;
pub mod picklist;
pub mod profile;
pub mod ranking;
pub mod record_id;
pub mod records;
pub mod review;
pub mod season;
pub mod standings;
pub mod timezone;
pub mod user;

pub use error::{DomainError, Result};
