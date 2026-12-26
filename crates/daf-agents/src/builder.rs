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
        let name = name.into();
        let builder = AgentBuilder {
            name: name.clone(),
            tools: Vec::new(),
            access: None,
        };
        assert_eq!(
            builder.name, name,
            "the builder starts from the caller's name"
        );
        builder
    }

    /// The agent name.
    #[must_use]
    pub fn name(&self) -> &str {
        debug_assert!(!self.name.is_empty(), "an agent is named");
        &self.name
    }

    /// Registered tool names, sorted (a HashMap keeps the registry order out
    /// of the API).
    #[must_use]
    pub fn tool_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.tools.keys().map(String::as_str).collect();
        names.sort_unstable();
        debug_assert!(
            names.windows(2).all(|pair| pair[0] <= pair[1]),
            "the registry's names come out sorted"
        );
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
        // An empty/unknown tool name is a typed Unknown below, every profile.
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
        assert!(!tool.name().is_empty(), "a registered tool is named");
        self.tools.push(Arc::new(tool));
        self
    }

    /// Wire daf-core's object-safe JSON boundary as the tools' only data
    /// surface (`generic::QueryAccess`/`MutationAccess` rows — e.g. one row
    /// per resource composed into a `DomainDataAccess`).
    #[must_use]
    pub fn generic_access(mut self, row: Arc<dyn daf_core::generic::DataAccess>) -> Self {
        assert!(
            self.access.is_none(),
            "agent access source wired twice: the second wiring must not silently replace the first"
        );
        self.access = Some(AccessSource::Generic(row));
        debug_assert!(
            matches!(self.access, Some(AccessSource::Generic(_))),
            "the generic surface is wired after the setter"
        );
        self
    }

    /// Wire daf-application's facade (`DataAccess::query`/`post`/`put`/
    /// `delete`) as the data surface.
    #[must_use]
    pub fn application_access(mut self, daf: Arc<daf_application::DataAccess>) -> Self {
        assert!(
            self.access.is_none(),
            "agent access source wired twice: the second wiring must not silently replace the first"
        );
        self.access = Some(AccessSource::Application(daf));
        debug_assert!(
            matches!(self.access, Some(AccessSource::Application(_))),
            "the application surface is wired after the setter"
        );
        self
    }

    /// Assemble. Panics on a tool-name collision (never silent shadowing).
    #[must_use]
    pub fn build(self) -> Agent {
        assert!(!self.name.is_empty(), "an agent must be named");
        let mut tools = HashMap::new();
        for tool in self.tools {
            let previous = tools.insert(tool.name().to_string(), tool);
            // Fail closed in every profile: a colliding registration must
            // never silently shadow the earlier tool (allowlist confusion).
            assert!(previous.is_none(), "tool names must not collide");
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
