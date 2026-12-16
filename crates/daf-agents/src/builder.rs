//! The minimal agent builder: a named agent, a tool registry, and the one
//! data source its tools may traverse.

use std::collections::HashMap;
use std::sync::Arc;

use daf_core::generic::{DomainDataAccess, Subject};
use serde_json::Value;

use crate::access::{AccessSource, ToolAccess};
use crate::tool::{Tool, ToolError};

/// The assembled agent.
pub struct Agent {
    name: String,
    tools: HashMap<String, Arc<dyn Tool>>,
    access: AccessSource,
}

impl Agent {
    /// Start building a named agent.
    #[must_use]
    pub fn builder(name: impl Into<String>) -> AgentBuilder {
        AgentBuilder {
            name: name.into(),
            tools: Vec::new(),
            access: None,
        }
    }

    /// The agent name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Registered tool names, sorted (a HashMap keeps the registry order out
    /// of the API).
    #[must_use]
    pub fn tool_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.tools.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Run a registered tool.
    ///
    /// The only DataAccess reachable inside the call is a freshly built
    /// [`ToolAccess`] over this agent's own source — a tool invocation can
    /// never smuggle a different surface in, and an agent wired without one
    /// denies everything (fail closed, by resource name).
    ///
    /// # Errors
    /// [`ToolError::Unknown`] for an unregistered tool name; otherwise
    /// whatever the tool's `call` returns.
    pub async fn run(
        &self,
        tool_name: &str,
        input: &Value,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        debug_assert!(!self.name.is_empty(), "an agent is named");
        debug_assert!(!tool_name.is_empty(), "a tool invocation names its tool");
        let tool = self
            .tools
            .get(tool_name)
            .ok_or_else(|| ToolError::Unknown {
                tool: tool_name.to_string(),
            })?;
        let access = ToolAccess::new(self.access.clone());
        tool.call(input, &access, subject).await
    }
}

/// Builder for [`Agent`].
pub struct AgentBuilder {
    name: String,
    tools: Vec<Arc<dyn Tool>>,
    access: Option<AccessSource>,
}

impl AgentBuilder {
    /// Register one tool. Registration order is not observable: the registry
    /// keys on [`Tool::name`].
    #[must_use]
    pub fn tool(mut self, tool: impl Tool + 'static) -> Self {
        debug_assert!(!tool.name().is_empty(), "a registered tool is named");
        self.tools.push(Arc::new(tool));
        self
    }

    /// Wire daf-core's object-safe JSON boundary as the tools' only data
    /// surface (`generic::QueryAccess`/`MutationAccess` rows — e.g. one row
    /// per resource composed into a `DomainDataAccess`).
    #[must_use]
    pub fn generic_access(mut self, row: Arc<dyn daf_core::generic::DataAccess>) -> Self {
        self.access = Some(AccessSource::Generic(row));
        self
    }

    /// Wire daf-application's facade (`DataAccess::query`/`post`/`put`/
    /// `delete`) as the data surface.
    #[must_use]
    pub fn application_access(mut self, daf: Arc<daf_application::DataAccess>) -> Self {
        self.access = Some(AccessSource::Application(daf));
        self
    }

    /// Assemble. Panics in debug on an empty name or a tool-name collision.
    #[must_use]
    pub fn build(self) -> Agent {
        debug_assert!(!self.name.is_empty(), "an agent must be named");
        let mut tools = HashMap::new();
        for tool in self.tools {
            let previous = tools.insert(tool.name().to_string(), tool);
            debug_assert!(previous.is_none(), "tool names must not collide");
        }
        Agent {
            name: self.name,
            tools,
            // Fail closed when the builder wired no source: an empty
            // DomainDataAccess denies every resource name.
            access: self.access.unwrap_or_else(|| {
                AccessSource::Generic(Arc::new(DomainDataAccess::new(Vec::new())))
            }),
        }
    }
}
