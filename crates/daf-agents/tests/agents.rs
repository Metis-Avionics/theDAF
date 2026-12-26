//! The daf-agents skeleton spec: registration and dispatch, the
//! data-access-only invariant at runtime, the fail-closed default, and the
//! rig bridge.

use std::collections::HashMap;
use std::sync::Arc;

use daf_agents::{
    AccessSource, Agent, NoopTool, RigTool, RigToolName, Tool, ToolAccess, ToolError,
};
use daf_application::DataAccess;
use daf_core::generic::Subject;
use daf_core::{JsonValue, PostInfo, Repository, native_cache};
use daf_repository::MemoryRepository;
use rig_core::tool::ToolContext;
use serde_json::{Value, json};

fn subject() -> Subject {
    Subject::new("sub-agent", "tenant-daf")
}

/// A test tool that touches data through the handle — the only surface a
/// `call` receives.
struct LookupTool;

#[async_trait::async_trait]
impl Tool for LookupTool {
    fn name(&self) -> &str {
        "lookup"
    }

    fn description(&self) -> &str {
        "queries the DAF data surface for a named resource"
    }

    async fn call(
        &self,
        input: &Value,
        access: &ToolAccess,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        let resource = input
            .get("resource")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::Invalid {
                tool: "lookup".to_string(),
                message: "input must name a resource".to_string(),
            })?;
        access.query(resource, None, subject).await
    }
}

impl RigToolName for LookupTool {
    const NAME: &'static str = "lookup";
}

async fn application_with_probe() -> (Arc<DataAccess>, String) {
    let repo: Arc<dyn Repository<JsonValue>> = Arc::new(MemoryRepository::new());
    let daf = DataAccess::new(repo, native_cache(), None, None)
        .allow_unauthenticated()
        .allow_unsigned_cache();
    let post = daf
        .post(
            PostInfo {
                resource_type: "widget".to_string(),
                data: HashMap::from([("name".to_string(), json!("probe"))]),
            },
            None,
        )
        .await
        .unwrap();
    let resource_id = post.resource_id.unwrap();
    (Arc::new(daf), resource_id.0)
}

#[tokio::test]
async fn noop_tool_runs_through_the_builder() {
    let agent = Agent::builder("plumbing").tool(NoopTool).build();
    assert_eq!(agent.name(), "plumbing");
    assert_eq!(agent.tool_names(), vec!["noop"]);

    let out = agent
        .run("noop", &json!({ "ignored": true }), &subject())
        .await
        .unwrap();
    assert_eq!(out, json!({ "tool": "noop" }));

    let err = agent
        .run("absent", &json!({}), &subject())
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::Unknown { tool } if tool == "absent"));
}

#[tokio::test]
async fn without_wired_data_access_every_tool_meets_a_fail_closed_boundary() {
    let agent = Agent::builder("plumbing").tool(LookupTool).build();
    // No access wired: the empty DomainDataAccess denies by name.
    let err = agent
        .run("lookup", &json!({ "resource": "nope" }), &subject())
        .await
        .unwrap_err();
    match err {
        ToolError::Access(daf_core::DataAccessError::Authorization(denial)) => {
            assert!(
                denial
                    .to_string()
                    .contains("'nope' is not served by this policy"),
                "the denial names the resource: {denial}"
            );
        }
        other => panic!("expected the fail-closed boundary denial, got {other:?}"),
    }
}

#[tokio::test]
async fn application_access_serves_a_tool_query() {
    let (daf, resource) = application_with_probe().await;
    let agent = Agent::builder("plumbing")
        .tool(LookupTool)
        .application_access(daf)
        .build();

    let out = agent
        .run("lookup", &json!({ "resource": resource }), &subject())
        .await
        .unwrap();
    assert_eq!(out.get("name").and_then(Value::as_str), Some("probe"));
}

#[tokio::test]
async fn rig_bridge_runs_a_daf_tool_through_the_rig_tool_contract() {
    use rig_core::tool::Tool as RigContract;

    let (daf, resource) = application_with_probe().await;
    let rig_tool = RigTool::new(LookupTool, AccessSource::Application(daf), subject());

    // The rig contract surface: const name, description, parameters, and a
    // dispatch through `ToolContext` that still honors the data path.
    assert_eq!(RigTool::<LookupTool>::NAME, "lookup");
    assert_eq!(
        <RigTool<LookupTool> as RigContract>::description(&rig_tool),
        "queries the DAF data surface for a named resource"
    );
    let parameters = <RigTool<LookupTool> as RigContract>::parameters(&rig_tool);
    assert_eq!(
        parameters.get("type").and_then(Value::as_str),
        Some("object")
    );

    let mut context = ToolContext::new();
    let out = rig_tool
        .call(&mut context, json!({ "resource": resource }))
        .await
        .unwrap();
    assert_eq!(out.get("name").and_then(Value::as_str), Some("probe"));
}

#[tokio::test]
async fn rig_bridge_rejects_the_same_way_the_agent_does() {
    use rig_core::tool::Tool as RigContract;

    let rig_tool = RigTool::new(
        NoopTool,
        AccessSource::Generic(Arc::new(daf_core::generic::DomainDataAccess::new(
            Vec::new(),
        ))),
        subject(),
    );
    let mut context = ToolContext::new();
    // NoopTool ignores the access handle, so this runs; the failure path is
    // the tool's own Invalid, mapped through the rig contract's error type.
    let out = rig_tool.call(&mut context, json!({})).await.unwrap();
    assert_eq!(out, json!({ "tool": "noop" }));

    struct RefusingTool;
    #[async_trait::async_trait]
    impl Tool for RefusingTool {
        fn name(&self) -> &str {
            "refusing"
        }
        fn description(&self) -> &str {
            "rejects everything, on purpose"
        }
        async fn call(
            &self,
            _input: &Value,
            _access: &ToolAccess,
            _subject: &Subject,
        ) -> Result<Value, ToolError> {
            Err(ToolError::Invalid {
                tool: "refusing".to_string(),
                message: "by design".to_string(),
            })
        }
    }
    impl RigToolName for RefusingTool {
        const NAME: &'static str = "refusing";
    }
    let refusing = RigTool::new(
        RefusingTool,
        AccessSource::Generic(Arc::new(daf_core::generic::DomainDataAccess::new(
            Vec::new(),
        ))),
        subject(),
    );
    let err = refusing.call(&mut context, json!({})).await.unwrap_err();
    assert!(matches!(err, ToolError::Invalid { tool, .. } if tool == "refusing"));
}

// ── unhappy path: registry collisions, malformed input, non-object args ─────

#[tokio::test]
#[should_panic(expected = "tool names must not collide")]
async fn duplicate_tool_registration_is_refused_not_shadowed() {
    // Two tools with one name: the second must never silently shadow the
    // first (allowlist confusion). Build refuses loudly in every profile.
    let _agent = Agent::builder("plumbing")
        .tool(NoopTool)
        .tool(NoopTool)
        .build();
}

#[tokio::test]
async fn empty_and_case_shifted_tool_names_are_unknown() {
    let agent = Agent::builder("plumbing").tool(NoopTool).build();
    for name in ["", "Noop", "noop ", " noop", "noop\u{0}"] {
        let err = agent.run(name, &json!({}), &subject()).await.unwrap_err();
        assert!(
            matches!(err, ToolError::Unknown { .. }),
            "tool name {name:?} must not dispatch"
        );
    }
}

#[tokio::test]
async fn malformed_tool_input_is_a_typed_refusal() {
    let agent = Agent::builder("plumbing").tool(LookupTool).build();
    for input in [
        json!({}),
        json!({"resource": 7}),
        json!([]),
        json!(null),
        json!("x"),
    ] {
        let err = agent.run("lookup", &input, &subject()).await.unwrap_err();
        assert!(
            matches!(err, ToolError::Invalid { ref tool, .. } if tool == "lookup"),
            "input {input} refused typed, got {err:?}"
        );
    }
}

#[tokio::test]
async fn non_object_arguments_are_refused_on_the_application_leg() {
    let (daf, _resource) = application_with_probe().await;
    let access = ToolAccess::new(AccessSource::Application(daf));
    for (label, result) in [
        (
            "query array filters",
            access.query("widget", Some(json!([1])), &subject()).await,
        ),
        (
            "post array",
            access.post("widget", json!([1]), &subject()).await,
        ),
        (
            "post string",
            access.post("widget", json!("x"), &subject()).await,
        ),
        (
            "put null",
            access.put("widget", json!(null), &subject()).await,
        ),
        (
            "put number",
            access.put("widget", json!(7), &subject()).await,
        ),
    ] {
        assert!(
            matches!(result, Err(ToolError::NotAnObject { .. })),
            "{label}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_subject_without_tenant_meets_the_policy_boundary() {
    // The generic leg denies by resource for an unscoped subject: an empty
    // identity/tenant pair is not a skeleton key.
    let agent = Agent::builder("plumbing").tool(LookupTool).build();
    let err = agent
        .run(
            "lookup",
            &json!({ "resource": "widget" }),
            &Subject::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, ToolError::Access(_)),
        "unscoped subject denied: {err:?}"
    );
}
