//! Fail-open sweep regressions (2026-12-19): builder naming/wiring and
//! rig dispatch-name agreement. (No signed per-tool-call surface and no
//! BetterAuth integration exist in this clone — typed closure in
//! `docs/fail-open-audit-2026-12-19.md`.)

use std::sync::Arc;

use daf_agents::{
    AccessSource, Agent, NoopTool, RigTool, RigToolName, Tool, ToolAccess, ToolError,
};
use daf_core::generic::{DomainDataAccess, Subject};
use serde_json::Value;

#[test]
#[should_panic(expected = "an agent must be named")]
fn empty_agent_name_panics() {
    let _ = Agent::builder("").build();
}

struct EmptyNameTool;
#[async_trait::async_trait]
impl Tool for EmptyNameTool {
    fn name(&self) -> &str {
        ""
    }
    fn description(&self) -> &str {
        "unnamed"
    }
    async fn call(
        &self,
        _input: &Value,
        _access: &ToolAccess,
        _subject: &Subject,
    ) -> Result<Value, ToolError> {
        Ok(Value::Null)
    }
}

#[test]
#[should_panic(expected = "a registered tool is named")]
fn empty_tool_name_panics() {
    let _ = Agent::builder("agent").tool(EmptyNameTool);
}

#[test]
#[should_panic(expected = "wired twice")]
fn access_source_wired_twice_panics() {
    let row = || AccessSource::Generic(Arc::new(DomainDataAccess::new(Vec::new())));
    let _ = match row() {
        AccessSource::Generic(g) => Agent::builder("agent")
            .generic_access(g)
            .generic_access(Arc::new(DomainDataAccess::new(Vec::new()))),
        AccessSource::Application(_) => unreachable!(),
    };
}

struct MismatchedTool;
#[async_trait::async_trait]
impl Tool for MismatchedTool {
    fn name(&self) -> &str {
        "actual"
    }
    fn description(&self) -> &str {
        "mismatched rig name"
    }
    async fn call(
        &self,
        _input: &Value,
        _access: &ToolAccess,
        _subject: &Subject,
    ) -> Result<Value, ToolError> {
        Ok(Value::Null)
    }
}
impl RigToolName for MismatchedTool {
    const NAME: &'static str = "advertised";
}

#[test]
#[should_panic(expected = "must equal")]
fn rig_tool_name_mismatch_panics() {
    let access = AccessSource::Generic(Arc::new(DomainDataAccess::new(Vec::new())));
    let _ = RigTool::new(MismatchedTool, access, Subject::new("caller", "tenant-a"));
}

#[test]
fn noop_tool_still_registers() {
    let agent = Agent::builder("agent").tool(NoopTool).build();
    assert_eq!(agent.tool_names(), vec!["noop"]);
}

#[tokio::test]
async fn tool_access_empty_resource_and_empty_identity_refused() {
    // Round two interaction check: ToolAccess's empty-resource guard is
    // debug-only, so the refusal must come from the lane underneath —
    // generic unknown-resource denial and the facade's empty-user rule.
    let generic = ToolAccess::new(AccessSource::Generic(Arc::new(DomainDataAccess::new(
        Vec::new(),
    ))));
    let subject = Subject::new("caller", "tenant-a");
    assert!(generic.query("", None, &subject).await.is_err());
    assert!(
        generic
            .post("", serde_json::json!({}), &subject)
            .await
            .is_err()
    );

    let repo: Arc<dyn daf_core::Repository<daf_core::JsonValue>> =
        Arc::new(daf_repository::MemoryRepository::new());
    let daf = Arc::new(
        daf_application::DataAccess::new(repo, daf_core::native_cache(), None, None)
            .allow_unsigned_cache()
            .allow_unauthenticated(),
    );
    let application = ToolAccess::new(AccessSource::Application(daf));
    let anonymous = Subject::new("", "tenant-a");
    assert!(
        application
            .post("widget", serde_json::json!({"name": "w"}), &anonymous)
            .await
            .is_err(),
        "empty tool identity must not cross the application bridge"
    );
    assert!(application.query("", None, &subject).await.is_err());
}
