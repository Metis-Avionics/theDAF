//! The rig bridge — a DAF [`Tool`](crate::tool::Tool) as rig's `rig_core::tool::Tool`.
//!
//! The adapter deliberately grants rig nothing but the tool call: rig's
//! dispatch `ToolContext` is ignored (no host capabilities reach tools), and
//! the wrapped [`ToolAccess`] is exactly the surface the DAF agent would
//! supply. rig 0.48 names tools with a `const NAME`, which an object-safe
//! trait cannot carry — hence [`RigToolName`] implemented alongside
//! [`crate::Tool`] on each concrete tool.

use daf_core::generic::Subject;
use rig_core::tool::ToolContext;
use serde_json::Value;

use crate::access::{AccessSource, ToolAccess};
use crate::tool::Tool as DafTool;

/// The rig-facing registration name for a tool.
///
/// `rig_core::tool::Tool::NAME` is an associated const, and consts are barred
/// from object-safe traits — so the DAF [`crate::Tool`] keeps its runtime
/// `name()` and concrete tools pin this const instead.
pub trait RigToolName {
    /// Equal to `Self: DafTool::name()` by convention; the rig dispatch sees
    /// exactly this.
    const NAME: &'static str;
}

// The reference tool is rig-usable out of the box.
impl RigToolName for crate::tool::NoopTool {
    const NAME: &'static str = "noop";
}

/// Adapter wrapping one DAF tool for rig's tool machinery.
pub struct RigTool<T> {
    tool: T,
    access: AccessSource,
    subject: Subject,
}

impl<T> RigTool<T>
where
    T: DafTool + RigToolName,
{
    /// Wrap `tool`, wiring `access` as its only data surface and `subject` as
    /// the verified caller for every dispatch.
    #[must_use]
    pub fn new(tool: T, access: AccessSource, subject: Subject) -> Self {
        // The rig dispatch name and the DAF tool name must agree: a
        // mismatch is allowlist confusion between two registries.
        assert!(!T::NAME.is_empty(), "a rig tool is named");
        assert_eq!(
            T::NAME,
            tool.name(),
            "RigToolName::NAME must equal Tool::name()"
        );
        Self {
            tool,
            access,
            subject,
        }
    }
}

impl<T> rig_core::tool::Tool for RigTool<T>
where
    T: DafTool + RigToolName,
{
    const NAME: &'static str = T::NAME;
    /// Tools take free-form JSON arguments; the DAF tool validates its own
    /// input (`ToolError::Invalid` for anything it refuses).
    type Args = serde_json::Value;
    type Output = serde_json::Value;
    type Error = crate::tool::ToolError;

    fn description(&self) -> String {
        let description = self.tool.description().to_string();
        debug_assert!(
            !description.is_empty(),
            "a wrapped tool carries its one-line contract"
        );
        description
    }

    fn parameters(&self) -> serde_json::Value {
        let schema = serde_json::json!({
            "type": "object",
            "additionalProperties": false,
        });
        assert_eq!(
            schema.get("type").and_then(Value::as_str),
            Some("object"),
            "the wrapped tool takes free-form object arguments"
        );
        schema
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        // No host capabilities cross: the context is dropped and the tool gets
        // the same data-access-only surface a DAF agent run would supply.
        let access = ToolAccess::new(self.access.clone());
        debug_assert!(
            !T::NAME.is_empty(),
            "the rig dispatch runs against a named tool"
        );
        self.tool.call(&args, &access, &self.subject).await
    }
}
