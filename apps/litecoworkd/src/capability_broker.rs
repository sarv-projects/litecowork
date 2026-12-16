//! Capability broker for Feature 006 golden connector Invocations (006-T08).
//!
//! READ operations require an explicit connector read grant distinct from a
//! CONNECTED Connection. Tokens resolve only through `ConnectionSecretBroker`.
//! Agents never supply URLs or raw credentials.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "CapabilityBroker mounts through Operator routes in later 006 tasks"
    )
)]

use crate::brokered_http::{BrokeredHttpClient, BrokeredHttpPurpose};

const GOLDEN_READ_OPERATION: &str = "github.issues.read";
const GOLDEN_WRITE_OPERATION: &str = "github.issues.comment.create";
const API_GITHUB_REPOS: &str = "https://api.github.com/repos/";
/// LiteCowork byte bound checked before any provider call (stricter than GitHub's 65,536 chars).
const GOLDEN_WRITE_MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BrokerError {
    MissingGrant,
    GrantExpired,
    MissingApproval,
    ApprovalDigestMismatch,
    SelfApprovalDenied,
    BodyOverBound,
    RepositoryScopeMismatch,
    ConnectionNotConnected,
    InvalidRepository,
    InvalidIssueNumber,
    Broker(String),
}

impl std::fmt::Display for BrokerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingGrant => write!(formatter, "connector read grant is required"),
            Self::GrantExpired => write!(formatter, "connector read grant has expired"),
            Self::MissingApproval => write!(formatter, "fresh Approval for the exact digest is required"),
            Self::ApprovalDigestMismatch => {
                write!(formatter, "Approval action digest does not match the request")
            }
            Self::SelfApprovalDenied => {
                write!(formatter, "agent principal cannot approve its own write")
            }
            Self::BodyOverBound => write!(formatter, "comment body exceeds the LiteCowork byte bound"),
            Self::RepositoryScopeMismatch => {
                write!(formatter, "grant repository scope does not match the request")
            }
            Self::ConnectionNotConnected => write!(formatter, "Connection is not CONNECTED"),
            Self::InvalidRepository => write!(formatter, "repository owner/name is invalid"),
            Self::InvalidIssueNumber => write!(formatter, "issue number is invalid"),
            Self::Broker(detail) => write!(formatter, "brokered HTTP refused: {detail}"),
        }
    }
}

/// Explicit connector read grant. Distinct from the Connection aggregate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectorReadGrant {
    pub connection_id: String,
    pub operation_id: String,
    pub repository_owner: String,
    pub repository_name: String,
    pub expires_at: String,
}

/// Normalized, untrusted golden-read projection (no credentials).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GoldenReadResult {
    pub connection_id: String,
    pub repository: String,
    pub operation_id: String,
    pub http_status: u16,
    pub body_bytes: usize,
    pub truncated: bool,
}

/// Normalized, untrusted golden-write projection (no credentials).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GoldenWriteResult {
    pub connection_id: String,
    pub repository: String,
    pub issue_number: u64,
    pub operation_id: String,
    pub invocation_id: String,
    pub action_digest: String,
    pub http_status: u16,
    pub body_bytes: usize,
    pub comment_id: Option<u64>,
}

/// Validate grant presence and repository scope before any brokered call.
pub(crate) fn authorize_golden_read(
    connection_status: &str,
    grant: Option<&ConnectorReadGrant>,
    connection_id: &str,
    repository_owner: &str,
    repository_name: &str,
) -> Result<(), BrokerError> {
    if connection_status != "CONNECTED" {
        return Err(BrokerError::ConnectionNotConnected);
    }
    let Some(grant) = grant else {
        return Err(BrokerError::MissingGrant);
    };
    if grant.connection_id != connection_id || grant.operation_id != GOLDEN_READ_OPERATION {
        return Err(BrokerError::MissingGrant);
    }
    if !valid_repo_segment(repository_owner) || !valid_repo_segment(repository_name) {
        return Err(BrokerError::InvalidRepository);
    }
    if grant.repository_owner != repository_owner || grant.repository_name != repository_name {
        return Err(BrokerError::RepositoryScopeMismatch);
    }
    let expires_at = time::OffsetDateTime::parse(
        &grant.expires_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| BrokerError::MissingGrant)?;
    if expires_at <= time::OffsetDateTime::now_utc() {
        return Err(BrokerError::GrantExpired);
    }
    Ok(())
}

fn valid_repo_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Build the fixed allowlisted issues URL for one repository. Never accepts a caller URL.
pub(crate) fn golden_read_issues_url(
    repository_owner: &str,
    repository_name: &str,
) -> Result<String, BrokerError> {
    if !valid_repo_segment(repository_owner) || !valid_repo_segment(repository_name) {
        return Err(BrokerError::InvalidRepository);
    }
    Ok(format!(
        "{API_GITHUB_REPOS}{repository_owner}/{repository_name}/issues?per_page=1"
    ))
}

/// Closed golden-write request used to compute the Approval-bound action digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GoldenWriteRequest {
    pub connection_id: String,
    pub repository_owner: String,
    pub repository_name: String,
    pub issue_number: u64,
    pub body: String,
    pub invocation_id: String,
}

/// Append the reconciliation client tag and refuse over-bound bodies before any call.
pub(crate) fn prepare_golden_write_body(request: &GoldenWriteRequest) -> Result<String, BrokerError> {
    if !valid_repo_segment(&request.repository_owner)
        || !valid_repo_segment(&request.repository_name)
    {
        return Err(BrokerError::InvalidRepository);
    }
    if request.issue_number == 0 {
        return Err(BrokerError::InvalidIssueNumber);
    }
    if request.invocation_id.trim().is_empty() || request.invocation_id.len() > 128 {
        return Err(BrokerError::InvalidIssueNumber);
    }
    let tag = format!("<!-- litecowork:{} -->", request.invocation_id);
    let mut tagged = request.body.clone();
    if !tagged.contains(&tag) {
        if !tagged.is_empty() && !tagged.ends_with('\n') {
            tagged.push('\n');
        }
        tagged.push_str(&tag);
    }
    if tagged.len() > GOLDEN_WRITE_MAX_BODY_BYTES {
        return Err(BrokerError::BodyOverBound);
    }
    Ok(tagged)
}

/// Canonical action digest: connection + owner/repo/issue + body sha256 + client tag.
pub(crate) fn golden_write_action_digest(request: &GoldenWriteRequest) -> Result<String, BrokerError> {
    use sha2::{Digest, Sha256};
    let tagged = prepare_golden_write_body(request)?;
    let body_digest = Sha256::digest(tagged.as_bytes());
    let mut hasher = Sha256::new();
    hasher.update(request.connection_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(request.repository_owner.as_bytes());
    hasher.update(b"/");
    hasher.update(request.repository_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(request.issue_number.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(hex::encode(body_digest).as_bytes());
    hasher.update(b"\0");
    hasher.update(format!("litecowork:{}", request.invocation_id).as_bytes());
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Fence golden write: CONNECTED Connection, no agent self-approval, exact digest Approval.
pub(crate) fn authorize_golden_write(
    connection_status: &str,
    request: &GoldenWriteRequest,
    approved_action_digest: Option<&str>,
    requester_is_agent: bool,
) -> Result<String, BrokerError> {
    if connection_status != "CONNECTED" {
        return Err(BrokerError::ConnectionNotConnected);
    }
    if requester_is_agent {
        return Err(BrokerError::SelfApprovalDenied);
    }
    let digest = golden_write_action_digest(request)?;
    let Some(approved) = approved_action_digest else {
        return Err(BrokerError::MissingApproval);
    };
    if approved != digest {
        return Err(BrokerError::ApprovalDigestMismatch);
    }
    Ok(digest)
}

pub(crate) fn golden_write_comment_url(
    repository_owner: &str,
    repository_name: &str,
    issue_number: u64,
) -> Result<String, BrokerError> {
    if !valid_repo_segment(repository_owner) || !valid_repo_segment(repository_name) {
        return Err(BrokerError::InvalidRepository);
    }
    if issue_number == 0 {
        return Err(BrokerError::InvalidIssueNumber);
    }
    Ok(format!(
        "{API_GITHUB_REPOS}{repository_owner}/{repository_name}/issues/{issue_number}/comments"
    ))
}

/// Authorize then (when a live client is supplied) GET through the Invocation allowlist.
/// Token injection stays with ConnectionSecretBroker; this path only proves URL policy.
pub(crate) async fn execute_golden_read_authorized(
    client: &BrokeredHttpClient,
    connection_status: &str,
    grant: Option<&ConnectorReadGrant>,
    connection_id: &str,
    repository_owner: &str,
    repository_name: &str,
) -> Result<GoldenReadResult, BrokerError> {
    authorize_golden_read(
        connection_status,
        grant,
        connection_id,
        repository_owner,
        repository_name,
    )?;
    let url = golden_read_issues_url(repository_owner, repository_name)?;
    // Authorization header is omitted here: production callers wrap with
    // ConnectionSecretBroker::with_secret. This proves allowlist + grant fencing only.
    let response = client
        .exchange(
            reqwest::Method::GET,
            &url,
            BrokeredHttpPurpose::Invocation,
            reqwest::header::HeaderMap::new(),
            None,
        )
        .await
        .map_err(|error| BrokerError::Broker(error.to_string()))?;
    let truncated = response.body.len() >= 1024 * 1024;
    Ok(GoldenReadResult {
        connection_id: connection_id.to_owned(),
        repository: format!("{repository_owner}/{repository_name}"),
        operation_id: GOLDEN_READ_OPERATION.to_owned(),
        http_status: response.status,
        body_bytes: response.body.len(),
        truncated,
    })
}

#[cfg(test)]
mod capability_broker_read_tests {
    use super::*;

    fn grant() -> ConnectorReadGrant {
        ConnectorReadGrant {
            connection_id: "connection-1".to_owned(),
            operation_id: GOLDEN_READ_OPERATION.to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            expires_at: "2099-01-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn capability_broker_read_refuses_without_grant_even_when_connected() {
        assert_eq!(
            authorize_golden_read("CONNECTED", None, "connection-1", "octo", "hello"),
            Err(BrokerError::MissingGrant)
        );
        assert_eq!(
            authorize_golden_read(
                "CONNECTED",
                Some(&grant()),
                "connection-1",
                "other",
                "hello"
            ),
            Err(BrokerError::RepositoryScopeMismatch)
        );
        assert_eq!(
            authorize_golden_read("DISCONNECTED", Some(&grant()), "connection-1", "octo", "hello"),
            Err(BrokerError::ConnectionNotConnected)
        );
        authorize_golden_read("CONNECTED", Some(&grant()), "connection-1", "octo", "hello")
            .expect("authorized");
        let mut expired = grant();
        expired.expires_at = "2000-01-01T00:00:00Z".to_owned();
        assert_eq!(
            authorize_golden_read("CONNECTED", Some(&expired), "connection-1", "octo", "hello"),
            Err(BrokerError::GrantExpired)
        );
    }

    #[test]
    fn capability_broker_read_builds_only_allowlisted_api_github_url() {
        let url = golden_read_issues_url("octo", "hello").expect("url");
        assert_eq!(
            url,
            "https://api.github.com/repos/octo/hello/issues?per_page=1"
        );
        crate::brokered_http::validate_brokered_url_policy(
            &url,
            BrokeredHttpPurpose::Invocation,
        )
        .expect("allowlisted");
        assert_eq!(
            golden_read_issues_url("../evil", "hello"),
            Err(BrokerError::InvalidRepository)
        );
    }

    fn write_request(body: &str) -> GoldenWriteRequest {
        GoldenWriteRequest {
            connection_id: "connection-1".to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            issue_number: 7,
            body: body.to_owned(),
            invocation_id: "inv-1".to_owned(),
        }
    }

    #[test]
    fn capability_broker_write_binds_approval_to_exact_digest_and_denies_self_approval() {
        let request = write_request("ship it");
        let digest = golden_write_action_digest(&request).expect("digest");
        assert!(digest.starts_with("sha256:"));
        assert_eq!(
            authorize_golden_write("CONNECTED", &request, None, false),
            Err(BrokerError::MissingApproval)
        );
        assert_eq!(
            authorize_golden_write("CONNECTED", &request, Some(&digest), true),
            Err(BrokerError::SelfApprovalDenied)
        );
        let changed = write_request("ship it now");
        assert_eq!(
            authorize_golden_write("CONNECTED", &changed, Some(&digest), false),
            Err(BrokerError::ApprovalDigestMismatch)
        );
        assert_eq!(
            authorize_golden_write("CONNECTED", &request, Some(&digest), false).expect("ok"),
            digest
        );
        let tagged = prepare_golden_write_body(&request).expect("body");
        assert!(tagged.contains("<!-- litecowork:inv-1 -->"));
        let over = write_request(&"x".repeat(GOLDEN_WRITE_MAX_BODY_BYTES));
        assert_eq!(
            prepare_golden_write_body(&over),
            Err(BrokerError::BodyOverBound)
        );
        let url = golden_write_comment_url("octo", "hello", 7).expect("url");
        assert_eq!(
            url,
            "https://api.github.com/repos/octo/hello/issues/7/comments"
        );
        crate::brokered_http::validate_brokered_url_policy(&url, BrokeredHttpPurpose::Invocation)
            .expect("allowlisted");
        let _ = GOLDEN_WRITE_OPERATION;
    }
}
