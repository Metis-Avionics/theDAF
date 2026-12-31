//! Echo/query and write/mutation domain behaviour over the generic contract.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(deprecated)]

use async_trait::async_trait;
use daf_core::generic::{
    DataAccess, DomainDataAccess, Idempotency as GenericIdempotency, MutationAccess,
    MutationContext, MutationDomain, MutationInfo, QueryAccess, QueryDomain, QueryInfo,
    StaticPolicyAuthorizer, Subject,
};
use daf_core::{DataAccessError, daf_row, daf_rows};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Query input fixture: the echoed value.
pub struct EchoInput {
    /// The value the domain echoes back.
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Query output fixture.
pub struct EchoOutput {
    /// The echoed value.
    pub value: i64,
    /// The verified caller's identity id.
    pub caller: String,
}

#[derive(Debug, Clone, Default)]
/// The no-op query domain fixture.
pub struct EchoQueryDomain;

#[async_trait]
impl QueryDomain<()> for EchoQueryDomain {
    const RESOURCE: &'static str = "echo";
    type Input = EchoInput;
    type Output = EchoOutput;

    async fn parse_arguments(arguments: &Value) -> Result<Self::Input, DataAccessError> {
        serde_json::from_value(arguments.clone()).map_err(|e| {
            DataAccessError::Validation(daf_core::ValidationError::new(format!(
                "invalid arguments: {e}"
            )))
        })
    }

    async fn run(
        &self,
        pool: Option<&()>,
        input: Self::Input,
        subject: &Subject,
    ) -> Result<Self::Output, DataAccessError> {
        if subject.tenant_id.is_empty() {
            return Err(DataAccessError::Authorization(
                daf_core::AuthorizationError::new("echo requires a tenant subject"),
            ));
        }
        let _ = daf_core::generic::required_pool(pool, "echo")?;
        Ok(EchoOutput {
            value: input.value,
            caller: subject.identity_id.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Mutation input fixture.
pub struct WriteInput {
    /// The value to write.
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Mutation output fixture.
pub struct WriteOutput {
    /// The written value.
    pub value: i64,
    /// Total writes recorded by the fixture.
    pub writes: u64,
}

#[derive(Debug, Default)]
/// Fixtures' shared write counter.
pub struct State {
    writes: Mutex<u64>,
}

#[derive(Debug, Clone, Default)]
/// The write-side mutation domain fixture.
pub struct EchoMutationDomain {
    state: std::sync::Arc<State>,
}

#[async_trait]
impl MutationDomain<String> for EchoMutationDomain {
    const RESOURCE: &'static str = "write";
    type Input = WriteInput;
    type Output = WriteOutput;

    async fn parse_arguments(arguments: &Value) -> Result<Self::Input, DataAccessError> {
        serde_json::from_value(arguments.clone()).map_err(|e| {
            DataAccessError::Validation(daf_core::ValidationError::new(format!(
                "invalid arguments: {e}"
            )))
        })
    }

    fn idempotency_key(&self, subject: &Subject, input: &Self::Input) -> Option<String> {
        Some(format!("{}/{}", subject.identity_id, input.value))
    }

    async fn run(
        &self,
        pool: Option<&String>,
        input: Self::Input,
        _subject: &Subject,
        _context: &MutationContext,
    ) -> Result<Self::Output, DataAccessError> {
        let pool = daf_core::generic::required_pool(pool, "write")?;
        if pool.is_empty() {
            return Err(DataAccessError::Repository(daf_core::RepositoryError::new(
                "pool refused",
            )));
        }
        let writes = {
            let mut state = self.state.writes.lock().unwrap();
            *state += 1;
            *state
        };
        Ok(WriteOutput {
            value: input.value,
            writes,
        })
    }
}

#[derive(Debug, Default)]
struct MemoryIdempotency {
    stored: Mutex<std::collections::HashMap<String, Value>>,
}

#[async_trait]
impl GenericIdempotency for MemoryIdempotency {
    async fn replay(&self, key: &str) -> Result<Option<Value>, DataAccessError> {
        Ok(self.stored.lock().unwrap().get(key).cloned())
    }

    async fn record(
        &self,
        key: &str,
        result: &Value,
        _ttl: Option<std::time::Duration>,
    ) -> Result<(), DataAccessError> {
        self.stored
            .lock()
            .unwrap()
            .insert(key.to_string(), result.clone());
        Ok(())
    }
}

#[tokio::test]
async fn typed_query_parses_runs_and_encodes() {
    let access = QueryAccess::new(EchoQueryDomain, Some(()));
    let subject = Subject::new("caller", "tenant");
    let result = access
        .query(
            &QueryInfo {
                resource: "echo".to_string(),
                arguments: Some(json!({"value": 42})),
            },
            &subject,
        )
        .await
        .unwrap();
    assert_eq!(result["value"], 42);
    assert_eq!(result["caller"], "caller");
}

#[tokio::test]
async fn query_access_denies_missing_pool_by_resource() {
    let access = QueryAccess::<EchoQueryDomain, ()>::new(EchoQueryDomain, None);
    let error = access
        .query(
            &QueryInfo {
                resource: "echo".to_string(),
                arguments: Some(json!({"value": 1})),
            },
            &Subject::new("caller", "tenant"),
        )
        .await
        .unwrap_err();
    let DataAccessError::Repository(message) = error else {
        panic!("expected repository error");
    };
    assert_eq!(message.0, "Postgres pool not configured; echo unavailable");
}

#[tokio::test]
async fn query_access_rejects_wrong_resource() {
    let access = QueryAccess::new(EchoQueryDomain, Some(()));
    let error = access
        .query(
            &QueryInfo {
                resource: "other".to_string(),
                arguments: Some(json!({"value": 1})),
            },
            &Subject::new("caller", "tenant"),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, DataAccessError::Validation(_)));
}

#[tokio::test]
async fn mutation_replays_without_a_second_side_effect() {
    let store = std::sync::Arc::new(MemoryIdempotency::default());
    let domain = EchoMutationDomain::default();
    let access =
        MutationAccess::new(domain, Some("pool".to_string())).with_idempotency(store.clone());
    let subject = Subject::new("caller", "tenant");
    let info = MutationInfo {
        resource: "write".to_string(),
        arguments: json!({"value": 7}),
    };
    let first = access
        .execute_mutation(&info, &subject, &MutationContext::new())
        .await
        .unwrap();
    let second = access
        .execute_mutation(&info, &subject, &MutationContext::new())
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first["writes"], 1);
}

#[tokio::test]
async fn denied_mutation_never_advances_written_count() {
    let domain = EchoMutationDomain::default();
    let access = MutationAccess::<_, String>::new(domain.clone(), None);
    let error = access
        .execute_mutation(
            &MutationInfo {
                resource: "write".to_string(),
                arguments: json!({"value": 7}),
            },
            &Subject::new("caller", "tenant"),
            &MutationContext::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, DataAccessError::Repository(_)));
    assert_eq!(*domain.state.writes.lock().unwrap(), 0);
}

#[tokio::test]
async fn domain_registry_refuses_unserved_resources() {
    let rows = vec![daf_row!(
        "echo",
        access = QueryAccess::new(EchoQueryDomain, Some(()))
    )];
    let registry = DomainDataAccess::new(rows);
    let error = registry
        .query(
            &QueryInfo {
                resource: "other".to_string(),
                arguments: Some(json!({"value": 1})),
            },
            &Subject::new("caller", "tenant"),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, DataAccessError::Authorization(_)));
}

#[tokio::test]
async fn static_policy_admits_and_enforces() {
    use daf_core::daf_policy;

    daf_policy! {
        policy struct EchoPolicy;
        query { "echo" => Authenticated }
        mutation { "write" => GlobalAdmin }
    }
    let policy = StaticPolicyAuthorizer::<EchoPolicy>::new();
    policy
        .authorize_query(&Subject::new("caller", "tenant"), "echo")
        .unwrap();
    let error = policy
        .authorize_query(&Subject::new("", ""), "echo")
        .unwrap_err();
    assert!(matches!(error, DataAccessError::Authorization(_)));

    let admin = Subject::new("admin", "tenant").with_global_admin(true);
    policy.authorize_mutation(&admin, "write").unwrap();
    let error = policy
        .authorize_mutation(&Subject::new("member", "tenant"), "write")
        .unwrap_err();
    assert!(matches!(error, DataAccessError::Authorization(_)));
}

#[tokio::test]
async fn daf_rows_composes_the_object_safe_row() {
    daf_rows! {
        pub fn query_rows(pool: Option<()>) ->
            Vec<(&'static str, std::sync::Arc<dyn daf_core::generic::DataAccess>)>;
        row "echo" => QueryAccess::new(EchoQueryDomain, pool)
    };
    let rows = query_rows(Some(()));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "echo");
    let result = rows[0]
        .1
        .query(
            &QueryInfo {
                resource: "echo".to_string(),
                arguments: Some(json!({"value": 4})),
            },
            &Subject::new("caller", "tenant"),
        )
        .await
        .unwrap();
    assert_eq!(result["value"], 4);
}

#[tokio::test]
async fn tenant_refusal_precedes_the_pool_denial() {
    let access = QueryAccess::<EchoQueryDomain, ()>::new(EchoQueryDomain, None);
    let error = access
        .query(
            &QueryInfo {
                resource: "echo".to_string(),
                arguments: Some(json!({"value": 1})),
            },
            &Subject::default(),
        )
        .await
        .unwrap_err();
    let DataAccessError::Authorization(message) = error else {
        panic!("tenant refusal must precede the pool denial");
    };
    assert_eq!(message.0, "echo requires a tenant subject");
}

#[test]
fn signed_subject_verifies_ml_dsa_before_tenant_use() {
    use daf_core::generic::SignedSubject;

    let keyring = thesix::crypto::Keyring::generate("subject-test").unwrap();
    let subject = Subject::new("caller", "tenant-a");
    let signed = SignedSubject::sign(&keyring, subject, 2_000, [7; 16]).unwrap();
    assert_eq!(
        signed.verify(&keyring, 1_000).unwrap().tenant_id,
        "tenant-a"
    );

    let mut tampered_tenant = signed.clone();
    tampered_tenant.subject.tenant_id = "tenant-b".to_string();
    assert!(tampered_tenant.verify(&keyring, 1_000).is_err());

    let mut tampered_payload = signed.clone();
    tampered_payload.signed.payload[0] ^= 0xff;
    assert!(tampered_payload.verify(&keyring, 1_000).is_err());
}

#[tokio::test]
async fn signed_policy_authorizer_fails_closed_on_tenant_tamper() {
    use daf_core::Authorizer;
    use daf_core::generic::{SignedPolicyAuthorizer, SignedSubject};
    use daf_core::{ResourceId, daf_policy};

    daf_policy! {
        policy struct TenantPolicy;
        query { "echo" => Tenant }
    }

    let keyring = std::sync::Arc::new(thesix::crypto::Keyring::generate("policy-test").unwrap());
    let authorizer = SignedPolicyAuthorizer::<TenantPolicy>::new(keyring.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signed = SignedSubject::sign(
        &keyring,
        Subject::new("caller", "tenant-a"),
        now + 600,
        [9; 16],
    )
    .unwrap();

    Authorizer::authorize(
        &authorizer,
        "query",
        Some(&ResourceId::new("echo")),
        None,
        Some(std::sync::Arc::new(signed.clone())),
    )
    .await
    .unwrap();

    let mut tampered = signed;
    tampered.subject.tenant_id = "tenant-b".to_string();
    let err = Authorizer::authorize(
        &authorizer,
        "query",
        Some(&ResourceId::new("echo")),
        None,
        Some(std::sync::Arc::new(tampered)),
    )
    .await;
    assert!(err.is_err(), "tenant tamper must fail closed");

    let static_authorizer = StaticPolicyAuthorizer::<TenantPolicy>::with_keyring(keyring.clone());
    let signed = SignedSubject::sign(
        &keyring,
        Subject::new("caller", "tenant-a"),
        2_000,
        [11; 16],
    )
    .unwrap();
    static_authorizer
        .authorize_query_signed(&signed, "echo", 1_000)
        .unwrap();
    let mut tampered = signed;
    tampered.subject.tenant_id = "tenant-b".to_string();
    assert!(
        static_authorizer
            .authorize_query_signed(&tampered, "echo", 1_000)
            .is_err()
    );
}
