//! Synchronization subsystem.
//!
//! S0 is a read-only mirror: Graph delta feeds a local state database, a pure
//! planner turns pending rows into ordered steps, and the engine executes them
//! against a local root. Remote deletions never delete local files.

pub mod engine;
pub mod models;
pub mod ports;

pub use engine::SyncEngine;
pub use models::{LocalFileInfo, SyncOptions, SyncReport};
pub use ports::{SyncGateway, SyncLocalStore, SyncRunGate, SyncRunGuard, SyncStateStore};
