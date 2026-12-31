//! The narrow data handle every tool receives.
//!
//! [`ToolAccess`] wraps exactly one DataAccess source behind a private field
//! and exposes only the four data operations (`query`/`post`/`put`/`delete`);
//! there is no way to name what it wraps, let alone extract it, so a tool
//! cannot reach keyring, storage, or transport from here.

use serde_json::Value;

use daf_core::generic::{MutationContext, MutationInfo, QueryInfo, Subject};
use daf_core::{ResourceId, UserId};

use crate::tool::ToolError;

/// The two DataAccess surfaces a tool may be wired to.
#[derive(Clone)]
pub enum AccessSource {
    /// daf-core's object-safe JSON boundary —
    /// `daf_core::generic::QueryAccess` / `MutationAccess` rows (typically a
    /// `daf_core::generic::DomainDataAccess`), addressed with
    /// `daf_core::generic::Subject`. The plan-of-record leg.
    Generic(std::sync::Arc<dyn daf_core::generic::DataAccess>),
    /// daf-application's tiered facade — `DataAccess::query`/`post`/`put`/
    /// `delete`, mapped onto the tool subject by identity (the 0.2-scoped
    /// `UserId` bridge: the facade predates the generic subject).
    Application(std::sync::Arc<daf_application::DataAccess>),
}

/// The data surface inside a [`crate::Tool::call`].
pub struct ToolAccess {
    source: AccessSource,
}

impl ToolAccess {
    /// Wrap a data source. The agent (or the test wiring) builds this; the
    /// tool only ever holds a `&ToolAccess`.
    #[must_use]
    pub fn new(source: AccessSource) -> Self {
        Self { source }
    }

    /// An empty resource name is caller (tool) input: a typed refusal
    /// in every profile, never a debug-only panic or an unnamed route.
    fn require_resource(resource: &str) -> Result<(), ToolError> {
        if resource.is_empty() {
            return Err(ToolError::Access(daf_core::DataAccessError::Validation(
                daf_core::ValidationError::new("resource must be named"),
            )));
        }
        Ok(())
    }

    /// Serve a JSON query for `resource`.
    ///
    /// `arguments` flows to the generic leg as the domain's parse input; the
    /// application leg reads object-shaped arguments as its filters.
    ///
    /// # Errors
    /// The underlying DataAccess failure ([`ToolError::Access`]), or
    /// [`ToolError::NotAnObject`] on the application leg's filters.
    pub async fn query(
        &self,
        resource: &str,
        arguments: Option<Value>,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        Self::require_resource(resource)?;
        match &self.source {
            AccessSource::Generic(row) => {
                let info = QueryInfo {
                    resource: resource.to_string(),
                    arguments,
                };
                Ok(row.query(&info, subject).await?)
            }
            AccessSource::Application(daf) => {
                let filters = match arguments {
                    None | Some(Value::Null) => None,
                    Some(Value::Object(map)) => Some(map.into_iter().collect()),
                    Some(other) => {
                        return Err(ToolError::NotAnObject {
                            operation: "query",
                            found: json_kind(&other),
                        });
                    }
                };
                let info = daf_core::QueryInfo {
                    resource_id: ResourceId::new(resource),
                    filters,
                    algorithm: None,
                };
                let user = user_from_subject(subject);
                let result = daf.query(info, Some(&user)).await?;
                Ok(result.data.unwrap_or(Value::Null))
            }
        }
    }

    /// Create data under `resource` (the generic leg dispatches a mutation;
    /// the application leg runs its `post`).
    ///
    /// # Errors
    /// The underlying DataAccess failure, or [`ToolError::NotAnObject`] when
    /// the payload is not an object.
    pub async fn post(
        &self,
        resource: &str,
        arguments: Value,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        Self::require_resource(resource)?;
        match &self.source {
            AccessSource::Generic(row) => {
                self.generic_mutation(row, resource, arguments, subject)
                    .await
            }
            AccessSource::Application(daf) => {
                let info = daf_core::PostInfo {
                    resource_type: resource.to_string(),
                    data: object_arguments(arguments, "post")?.into_iter().collect(),
                };
                let user = user_from_subject(subject);
                let result = daf.post(info, Some(&user)).await?;
                Ok(result.data.unwrap_or(Value::Null))
            }
        }
    }

    /// Update data under `resource`.
    ///
    /// # Errors
    /// The underlying DataAccess failure, or [`ToolError::NotAnObject`] when
    /// the payload is not an object.
    pub async fn put(
        &self,
        resource: &str,
        arguments: Value,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        Self::require_resource(resource)?;
        match &self.source {
            AccessSource::Generic(row) => {
                self.generic_mutation(row, resource, arguments, subject)
                    .await
            }
            AccessSource::Application(daf) => {
                let info = daf_core::PutInfo {
                    resource_id: ResourceId::new(resource),
                    data: object_arguments(arguments, "put")?.into_iter().collect(),
                };
                let user = user_from_subject(subject);
                let result = daf.put(info, Some(&user)).await?;
                Ok(result.data.unwrap_or(Value::Null))
            }
        }
    }

    /// Delete `resource`.
    ///
    /// # Errors
    /// The underlying DataAccess failure.
    pub async fn delete(&self, resource: &str, subject: &Subject) -> Result<Value, ToolError> {
        Self::require_resource(resource)?;
        match &self.source {
            AccessSource::Generic(row) => {
                let info = MutationInfo {
                    resource: resource.to_string(),
                    arguments: Value::Null,
                };
                Ok(row
                    .execute_mutation(&info, subject, &MutationContext::new())
                    .await?)
            }
            AccessSource::Application(daf) => {
                let info = daf_core::DeleteInfo {
                    resource_id: ResourceId::new(resource),
                };
                let user = user_from_subject(subject);
                let result = daf.delete(info, Some(&user)).await?;
                Ok(result.data.unwrap_or(Value::Null))
            }
        }
    }

    async fn generic_mutation(
        &self,
        row: &std::sync::Arc<dyn daf_core::generic::DataAccess>,
        resource: &str,
        arguments: Value,
        subject: &Subject,
    ) -> Result<Value, ToolError> {
        Self::require_resource(resource)?;
        let info = MutationInfo {
            resource: resource.to_string(),
            arguments,
        };
        Ok(row
            .execute_mutation(&info, subject, &MutationContext::new())
            .await?)
    }
}

/// JSON-object requirement for the application-leg payloads.
fn object_arguments(
    arguments: Value,
    operation: &'static str,
) -> Result<serde_json::Map<String, Value>, ToolError> {
    match arguments {
        Value::Object(map) => Ok(map),
        other => Err(ToolError::NotAnObject {
            operation,
            found: json_kind(&other),
        }),
    }
}

fn json_kind(value: &Value) -> &'static str {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    debug_assert!(!kind.is_empty(), "a refusal names the JSON kind it found");
    kind
}

/// The application facade predates `generic::Subject`, so the tool subject
/// crosses the 0.2 bridge by identity — the same bridge
/// `daf_core::generic::subject_from_legacy_user` documents, minus the tenant
/// the facade itself does not carry.
#[allow(deprecated)]
fn user_from_subject(subject: &Subject) -> UserId {
    let user = UserId(subject.identity_id.clone());
    assert_eq!(
        user.0, subject.identity_id,
        "the 0.2 bridge copies the identity verbatim"
    );
    user
}
