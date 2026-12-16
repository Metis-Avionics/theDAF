//! The tool contract.
//!
//! A [`Tool`] is a named, described computation the agent layer dispatches.
//! Its signature is the invariant: `call` receives the tool's JSON `input`,
//! the verified `daf_core::generic::Subject`, and `&ToolAccess` — the only
//! data surface in scope. There is no repository, no keyring, no transport,
//! no cache parameter, and `ToolAccess` offers nothing but the four DataAccess
//! operations, so a tool struct cannot reach anything else even by accident.

use serde_json::Value;

use daf_core::generic::Subject;

use crate::access::ToolAccess;

/// Agent-layer tool failures.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    /// The DataAccess surface underneath the call failed.
    #[error("data access error: {0}")]
    Access(#[from] daf_core::DataAccessError),
    /// The requested tool is not registered on this agent.
    #[error("tool '{tool}' is not registered on this agent")]
    Unknown {
        /// The tool name the dispatch looked for.
        tool: String,
    },
    /// The tool itself rejected its input (fail closed, with the reason).
    #[error("tool '{tool}' rejected its input: {message}")]
    Invalid {
        /// The tool that refused its input.
        tool: String,
        /// The refusal reason, from the tool itself.
        message: String,
    },
    /// The application-leg mapping expects JSON-object arguments.
    #[error("'{operation}' expects JSON-object arguments; got {found}")]
    NotAnObject {
        /// The DataAccess operation that hit a non-object argument payload.
        operation: &'static str,
        /// The JSON type the payload actually was.
        found: &'static str,
    },
}

/// A tool the agent layer can run.
///
/// # The data-access invariant
///
/// Tools access data ONLY through DataAccess: [`daf_core::generic::QueryAccess`]/
/// [`daf_core::generic::MutationAccess`] rows (object-safe JSON boundary with
/// `daf_core::generic::Subject`) or the application facade's
/// `DataAccess::query`/`post`/`put`/`delete`. Both arrive through
/// [`ToolAccess`]; a keyring, a storage pool, or a transport is unreachable
/// from a tool struct because no such surface is a parameter of [`Tool::call`]
/// and none can be obtained from `ToolAccess`.
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    /// Stable registration name; the agent registry keys on it.
    fn name(&self) -> &str;

    /// One-line contract: what the tool does and when to pick it.
    fn description(&self) -> &str;

    /// Run the tool.
    ///
    /// # Errors
    /// [`ToolError::Access`] when the DataAccess surface fails;
    /// [`ToolError::Invalid`] when the tool rejects its own input.
    async fn call(
        &self,
        input: &Value,
        access: &ToolAccess,
        subject: &Subject,
    ) -> Result<Value, ToolError>;
}

/// The reference no-op tool: it registers, runs, and touches nothing.
///
/// Every other tool is this shape with a real body; the data-access invariant
/// applies to them all equally.
pub struct NoopTool;

#[async_trait::async_trait]
impl Tool for NoopTool {
    fn name(&self) -> &str {
        let name = "noop";
        assert!(
            name.chars().all(|c| !c.is_whitespace()),
            "a tool's registration name is a single token — the registry keys on it verbatim"
        );
        name
    }

    fn description(&self) -> &str {
        let description = "returns an empty object; the reference plumbing tool";
        assert!(
            description.contains("empty object"),
            "the one-line contract names what the tool returns"
        );
        description
    }

    async fn call(
        &self,
        _input: &Value,
        _access: &ToolAccess,
        _subject: &Subject,
    ) -> Result<Value, ToolError> {
        let out = serde_json::json!({ "tool": "noop" });
        assert_eq!(
            out.get("tool").and_then(Value::as_str),
            Some("noop"),
            "the reference tool labels its own result"
        );
        Ok(out)
    }
}
