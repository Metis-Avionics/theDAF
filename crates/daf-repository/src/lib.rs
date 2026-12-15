//! Repository implementations: the in-memory one and the storage-backed ones
//! higher in the dependency graph.
//!
//! Every implementation answers to `daf_core::Repository`; none of them
//! authorize or shape data for a transport.
#![allow(clippy::assertions_on_constants)]
pub mod memory;

pub use crate::memory::MemoryRepository;
