//! Legacy Firebird `.FDB` -> PostgreSQL + SQLite migrator for multi-store Abarrotes PDV / eleventa.

pub mod cp1252;
pub mod dedup;
pub mod epoch;
pub mod firebird;
pub mod layaway_reconcile;
pub mod loader;
pub mod reconcile_labels;
pub mod reconcile_store;
mod variant;
mod outcomes;
pub mod cleanup;
