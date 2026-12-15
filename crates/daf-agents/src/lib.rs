//! `daf-agents` — the agentic layer over DAF's data-access contract, on rig.
//!
//! ## The data-access invariant
//!
//! A [`Tool`] reaches data **only** through DataAccess — never through a
//! keyring, a repository, a transport, or a raw cache. The contract is
//! compile-enforced, not a comment: [`Tool::call`] receives `&ToolAccess`, and
//! `ToolAccess` holds one private field — a wrapped
//! [`AccessSource::Generic`] row over daf-core's object-safe JSON boundary
//! ([`daf_core::generic::QueryAccess`]/[`daf_core::generic::MutationAccess`]
//! with `daf_core::generic::Subject`, typically composed into a
//! `daf_core::generic::DomainDataAccess`) or a wrapped [`AccessSource::Application`]
//! daf-application facade (`DataAccess::query`/`post`/`put`/`delete`),
//! mapped onto `daf_core::generic::Subject` by identity. `ToolAccess`
//! exposes exactly the four data operations — no getters for the wrapped
//! source — so a tool struct literally cannot reach keyring, storage, or
//! transport: there is no such name in scope for its `call`.
//!
//! The wiring lives with the agent, not the tool:
//! [`AgentBuilder::generic_access`] /
//! [`AgentBuilder::application_access`] supply the surface; with none wired,
//! [`Agent::run`] fails closed through an empty
//! `daf_core::generic::DomainDataAccess`, which denies (by name) every
//! resource a tool tries to touch.
//!
//! ## The rig bridge
//!
//! [`RigTool`] adapts a DAF tool into rig's `rig_core::tool::Tool` contract
//! (pinned `=0.48.0-rc.2`, default features off — the tool machinery needs no
//! transport). rig dispatch hands the wrapper a `ToolContext`; the wrapper
//! ignores it (no host capabilities are granted to tools) and runs the tool
//! with the same `ToolAccess` the DAF agent would supply. Implement
//! [`RigToolName`] alongside [`Tool`] to name the adapter;
//! [`NoopTool`] is the reference plumbing tool, registered through the
//! builder in its wiring test.
#![forbid(unsafe_code)]
#![allow(deprecated)]

pub mod access;
pub mod builder;
pub mod rig;
pub mod tool;

pub use access::{AccessSource, ToolAccess};
pub use builder::{Agent, AgentBuilder};
pub use rig::{RigTool, RigToolName};
pub use tool::{NoopTool, Tool, ToolError};
