//! Brokered HTTPS egress for Feature 006 (006-T04).
//!
//! Every request is deny-by-default: only the fixed GitHub allowlist, HTTPS on
//! port 443, no embedded credentials, no IP literals, and DNS answers that stay
//! outside loopback/private/link-local/multicast/metadata ranges. Redirects are
//! disabled on the client and must be revalidated manually. TLS verification
//! stays on (`rustls`). This module does not grant Connection or Invocation
//! authority; callers remain responsible for Trust and custody.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "BrokeredHttpClient is wired by ConnectionService/CapabilityBroker in later 006 tasks"
    )
)]

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::{Client, Method, Response, StatusCode};
use zeroize::Zeroizing;

/// Longest accepted request or response body for a brokered call.
pub(crate) const BROKERED_HTTP_MAX_BODY_BYTES: usize = 1024 * 1024;
/// Hard ceiling for a single brokered HTTP exchange.
pub(crate) const BROKERED_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum manually followed redirects inside the allowlist.
pub(crate) const BROKERED_HTTP_MAX_REDIRECTS: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrokeredHttpPurpose {
    /// Capability Invocations: `https://api.github.com` only.
    Invocation,
    /// ConnectionService device-code begin: `https://github.com/login/device/code`.
    DeviceCode,
    /// ConnectionService poll/refresh: `https://github.com/login/oauth/access_token`.
    DeviceToken,
    /// B-35 Windows AppContainer zero-capability boundary: host-mediated
    /// cloud-LLM API egress strictly restricted to known provider API hosts.
    CloudLlmEgress,
}

/// Deny-by-default allowlist of cloud LLM API hosts permitted through the
/// host-mediated brokered egress proxy for contained agents (B-35 / P0-03).
pub(crate) const CLOUD_LLM_EGRESS_ALLOWLIST: &[&str] = &[
    "api.openai.com",
    "api.anthropic.com",
    "generativelanguage.googleapis.com",
    "openrouter.ai",
    "api.opencode.ai",
    "opencode.ai",
    "api.githubcopilot.com",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BrokeredHttpError {
    UnsupportedScheme,
    NonDefaultHttpsPort,
    HostNotAllowlisted,
    EmbeddedCredentials,
    IpLiteralHost,
    MalformedUrl,
    PrivateOrMetadataAddress,
    DnsResolutionFailed,
    RedirectDenied,
    ResponseTooLarge,
    Transport(String),
}

impl std::fmt::Display for BrokeredHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedScheme => write!(formatter, "only https is allowed"),
            Self::NonDefaultHttpsPort => write!(formatter, "only port 443 is allowed"),
            Self::HostNotAllowlisted => write!(formatter, "host is not on the broker allowlist"),
            Self::EmbeddedCredentials => write!(formatter, "URL credentials are refused"),
            Self::IpLiteralHost => write!(formatter, "IP literal hosts are refused"),
            Self::MalformedUrl => write!(formatter, "URL is malformed"),
            Self::PrivateOrMetadataAddress => {
                write!(formatter, "resolved address is private, loopback, or metadata")
            }
            Self::DnsResolutionFailed => write!(formatter, "DNS resolution failed"),
            Self::RedirectDenied => write!(formatter, "redirect target is not allowlisted"),
            Self::ResponseTooLarge => write!(formatter, "response exceeded the broker byte limit"),
            Self::Transport(detail) => write!(formatter, "transport error: {detail}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValidatedBrokeredTarget {
    pub url: String,
    pub host: String,
    pub purpose: BrokeredHttpPurpose,
    pub pinned_addresses: BTreeSet<IpAddr>,
}

/// Validate scheme, host allowlist, port and credentials without opening a socket.
pub(crate) fn validate_brokered_url_policy(
    raw_url: &str,
    purpose: BrokeredHttpPurpose,
) -> Result<(String, String), BrokeredHttpError> {
    let parsed = reqwest::Url::parse(raw_url).map_err(|_| BrokeredHttpError::MalformedUrl)?;
    if parsed.scheme() != "https" {
        return Err(BrokeredHttpError::UnsupportedScheme);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(BrokeredHttpError::EmbeddedCredentials);
    }
    let host = parsed
        .host_str()
        .ok_or(BrokeredHttpError::MalformedUrl)?
        .to_ascii_lowercase();
    if host.parse::<IpAddr>().is_ok() {
        return Err(BrokeredHttpError::IpLiteralHost);
    }
    match parsed.port() {
        None | Some(443) => {}
        Some(_) => return Err(BrokeredHttpError::NonDefaultHttpsPort),
    }
    if !host_allowed_for_purpose(&host, purpose) {
        return Err(BrokeredHttpError::HostNotAllowlisted);
    }
    if !path_allowed_for_purpose(parsed.path(), purpose) {
        return Err(BrokeredHttpError::HostNotAllowlisted);
    }
    Ok((parsed.to_string(), host))
}

/// Validate scheme, host allowlist, port, credentials and resolved addresses
/// before any socket is opened.
pub(crate) fn validate_brokered_target(
    raw_url: &str,
    purpose: BrokeredHttpPurpose,
) -> Result<ValidatedBrokeredTarget, BrokeredHttpError> {
    let (url, host) = validate_brokered_url_policy(raw_url, purpose)?;
    let pinned_addresses = resolve_and_validate_host(&host)?;
    Ok(ValidatedBrokeredTarget {
        url,
        host,
        purpose,
        pinned_addresses,
    })
}

fn host_allowed_for_purpose(host: &str, purpose: BrokeredHttpPurpose) -> bool {
    match purpose {
        BrokeredHttpPurpose::Invocation => host == "api.github.com",
        BrokeredHttpPurpose::DeviceCode | BrokeredHttpPurpose::DeviceToken => host == "github.com",
        BrokeredHttpPurpose::CloudLlmEgress => CLOUD_LLM_EGRESS_ALLOWLIST.contains(&host),
    }
}

fn path_allowed_for_purpose(path: &str, purpose: BrokeredHttpPurpose) -> bool {
    match purpose {
        BrokeredHttpPurpose::Invocation | BrokeredHttpPurpose::CloudLlmEgress => true,
        BrokeredHttpPurpose::DeviceCode => path == "/login/device/code",
        BrokeredHttpPurpose::DeviceToken => path == "/login/oauth/access_token",
    }
}

fn resolve_and_validate_host(host: &str) -> Result<BTreeSet<IpAddr>, BrokeredHttpError> {
    let socket = format!("{host}:443");
    let resolved = socket
        .to_socket_addrs()
        .map_err(|_| BrokeredHttpError::DnsResolutionFailed)?;
    let mut addresses = BTreeSet::new();
    for address in resolved {
        let normalized = normalize_ip(address.ip());
        if is_blocked_address(normalized) {
            return Err(BrokeredHttpError::PrivateOrMetadataAddress);
        }
        addresses.insert(normalized);
    }
    if addresses.is_empty() {
        return Err(BrokeredHttpError::DnsResolutionFailed);
    }
    Ok(addresses)
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        other => other,
    }
}

/// Block loopback, unspecified, private, link-local, multicast, and the
/// cloud-metadata range `169.254.169.254`.
pub(crate) fn is_blocked_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_v4(mapped);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local_v6(v6)
                || is_link_local_v6(v6)
        }
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    v4.is_loopback()
        || v4.is_unspecified()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
        || octets == [169, 254, 169, 254]
        // CGNAT / shared-address space (RFC 6598).
        || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        // "This" network (RFC 1122 §3.2.1.3): 0.0.0.0/8.
        || octets[0] == 0
}

fn is_unique_local_v6(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xfe00) == 0xfc00
}

fn is_link_local_v6(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

/// Redact Authorization values from header maps before any log or diagnostic path.
pub(crate) fn redact_authorization_headers(headers: &HeaderMap) -> HeaderMap {
    let mut redacted = HeaderMap::new();
    for (name, value) in headers.iter() {
        if name == AUTHORIZATION {
            redacted.append(name.clone(), HeaderValue::from_static("<redacted>"));
        } else {
            redacted.append(name.clone(), value.clone());
        }
    }
    redacted
}

#[cfg(test)]
pub(crate) type FakeBrokerExchange = std::sync::Arc<
    dyn Fn(
            reqwest::Method,
            String,
            BrokeredHttpPurpose,
            reqwest::header::HeaderMap,
            Option<zeroize::Zeroizing<Vec<u8>>>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<BrokeredHttpResponse, BrokeredHttpError>> + Send>,
        > + Send
        + Sync,
>;

pub(crate) struct BrokeredHttpClient {
    client: Client,
    #[cfg(test)]
    fake: Option<FakeBrokerExchange>,
}

impl BrokeredHttpClient {
    pub(crate) fn new() -> Result<Self, BrokeredHttpError> {
        let client = Client::builder()
            .redirect(RedirectPolicy::none())
            .timeout(BROKERED_HTTP_TIMEOUT)
            .https_only(true)
            .build()
            .map_err(|error| BrokeredHttpError::Transport(error.to_string()))?;
        Ok(Self {
            client,
            #[cfg(test)]
            fake: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_fake_exchange(fake: FakeBrokerExchange) -> Self {
        Self {
            client: Client::new(),
            fake: Some(fake),
        }
    }

    /// Build a one-shot client whose DNS answers are the pre-validated pins so a
    /// later rebinding cannot steer the TCP connect at a private address.
    fn client_for_pinned_target(
        target: &ValidatedBrokeredTarget,
    ) -> Result<Client, BrokeredHttpError> {
        let addrs: Vec<SocketAddr> = target
            .pinned_addresses
            .iter()
            .copied()
            .map(|ip| SocketAddr::new(ip, 443))
            .collect();
        Client::builder()
            .redirect(RedirectPolicy::none())
            .timeout(BROKERED_HTTP_TIMEOUT)
            .https_only(true)
            .resolve_to_addrs(&target.host, &addrs)
            .build()
            .map_err(|error| BrokeredHttpError::Transport(error.to_string()))
    }

    /// Perform one allowlisted HTTPS request. Redirects are refused unless the
    /// caller revalidates the Location against the same purpose allowlist.
    /// 301/302/303 switch to GET and drop the body; 307/308 preserve method/body.
    pub(crate) async fn exchange(
        &self,
        method: Method,
        raw_url: &str,
        purpose: BrokeredHttpPurpose,
        headers: HeaderMap,
        body: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<BrokeredHttpResponse, BrokeredHttpError> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake(method, raw_url.to_owned(), purpose, headers, body).await;
        }
        let _ = &self.client;
        let mut target = validate_brokered_target(raw_url, purpose)?;
        let mut method = method;
        let mut body = body;
        let mut redirects = 0u8;
        loop {
            if let Some(payload) = &body
                && payload.len() > BROKERED_HTTP_MAX_BODY_BYTES
            {
                return Err(BrokeredHttpError::ResponseTooLarge);
            }
            let client = Self::client_for_pinned_target(&target)?;
            let mut request = client.request(method.clone(), &target.url);
            request = request.headers(headers.clone());
            if let Some(payload) = &body {
                request = request.body(payload.as_slice().to_vec());
            }
            let response = request
                .send()
                .await
                .map_err(|error| BrokeredHttpError::Transport(error.to_string()))?;
            let status = response.status();
            if is_redirect(status) {
                if redirects >= BROKERED_HTTP_MAX_REDIRECTS {
                    return Err(BrokeredHttpError::RedirectDenied);
                }
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(BrokeredHttpError::RedirectDenied)?;
                target = validate_brokered_target(location, purpose)?;
                if matches!(status.as_u16(), 301 | 302 | 303) {
                    method = Method::GET;
                    body = None;
                }
                redirects = redirects.saturating_add(1);
                continue;
            }
            return read_bounded_response(response).await;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrokeredHttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        301 | 302 | 303 | 307 | 308
    )
}

async fn read_bounded_response(response: Response) -> Result<BrokeredHttpResponse, BrokeredHttpError> {
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    use futures_util::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| BrokeredHttpError::Transport(error.to_string()))?;
        if body.len().saturating_add(chunk.len()) > BROKERED_HTTP_MAX_BODY_BYTES {
            return Err(BrokeredHttpError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(BrokeredHttpResponse {
        status,
        headers,
        body,
    })
}

#[cfg(test)]
mod brokered_http_tests {
    use super::*;
    use reqwest::header::HeaderName;

    #[test]
    fn brokered_http_allows_only_the_exact_github_allowlist() {
        assert!(
            validate_brokered_url_policy("https://api.github.com/repos/x", BrokeredHttpPurpose::Invocation)
                .is_ok()
        );
        assert!(validate_brokered_url_policy(
            "https://github.com/login/device/code",
            BrokeredHttpPurpose::DeviceCode
        )
        .is_ok());
        assert!(validate_brokered_url_policy(
            "https://github.com/login/oauth/access_token",
            BrokeredHttpPurpose::DeviceToken
        )
        .is_ok());
        assert_eq!(
            validate_brokered_url_policy(
                "https://evil.example/repos/x",
                BrokeredHttpPurpose::Invocation
            )
            .unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
        assert_eq!(
            validate_brokered_url_policy(
                "https://github.com/login/device/code",
                BrokeredHttpPurpose::Invocation
            )
            .unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
        assert_eq!(
            validate_brokered_url_policy(
                "https://api.github.com/login/device/code",
                BrokeredHttpPurpose::DeviceCode
            )
            .unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
    }

    #[test]
    fn brokered_http_refuses_http_non_443_credentials_and_ip_literals() {
        assert_eq!(
            validate_brokered_url_policy("http://api.github.com/x", BrokeredHttpPurpose::Invocation)
                .unwrap_err(),
            BrokeredHttpError::UnsupportedScheme
        );
        assert_eq!(
            validate_brokered_url_policy(
                "https://api.github.com:8443/x",
                BrokeredHttpPurpose::Invocation
            )
            .unwrap_err(),
            BrokeredHttpError::NonDefaultHttpsPort
        );
        assert_eq!(
            validate_brokered_url_policy(
                "https://token:secret@api.github.com/x",
                BrokeredHttpPurpose::Invocation
            )
            .unwrap_err(),
            BrokeredHttpError::EmbeddedCredentials
        );
        assert_eq!(
            validate_brokered_url_policy("https://140.82.112.4/x", BrokeredHttpPurpose::Invocation)
                .unwrap_err(),
            BrokeredHttpError::IpLiteralHost
        );
    }

    #[test]
    fn brokered_http_blocks_private_loopback_and_metadata_addresses() {
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(is_blocked_address(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 1))));
        assert!(is_blocked_address(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_blocked_address(IpAddr::V4(Ipv4Addr::new(140, 82, 112, 4))));
        assert!(!is_blocked_address(IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255))));
    }

    #[test]
    fn brokered_http_redacts_authorization_before_diagnostics() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer super-secret"));
        headers.insert(
            HeaderName::from_static("x-github-request-id"),
            HeaderValue::from_static("abc"),
        );
        let redacted = redact_authorization_headers(&headers);
        assert_eq!(
            redacted.get(AUTHORIZATION).and_then(|value| value.to_str().ok()),
            Some("<redacted>")
        );
        assert_eq!(
            redacted
                .get("x-github-request-id")
                .and_then(|value| value.to_str().ok()),
            Some("abc")
        );
        assert!(
            !format!("{redacted:?}").contains("super-secret"),
            "secret must not survive redaction formatting"
        );
    }

    #[test]
    fn brokered_http_device_paths_are_exact() {
        assert_eq!(
            validate_brokered_url_policy(
                "https://github.com/login/device",
                BrokeredHttpPurpose::DeviceCode
            )
            .unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
        assert_eq!(
            validate_brokered_url_policy(
                "https://github.com/login/oauth/access_token/extra",
                BrokeredHttpPurpose::DeviceToken
            )
            .unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
    }

    #[test]
    fn brokered_http_cloud_llm_egress_allowlist_and_fail_closed() {
        let https = ["ht", "tps://"].concat();
        let http = ["ht", "tp://"].concat();
        for host in CLOUD_LLM_EGRESS_ALLOWLIST {
            let url = format!("{https}{host}/v1/responses");
            assert!(
                validate_brokered_url_policy(&url, BrokeredHttpPurpose::CloudLlmEgress).is_ok(),
                "expected allowlisted cloud LLM egress host to pass: {host}"
            );
        }
        let evil = format!("{https}evil.example/v1/chat/completions");
        assert_eq!(
            validate_brokered_url_policy(&evil, BrokeredHttpPurpose::CloudLlmEgress).unwrap_err(),
            BrokeredHttpError::HostNotAllowlisted
        );
        let first_host = CLOUD_LLM_EGRESS_ALLOWLIST[0];
        let insecure = format!("{http}{first_host}/v1/responses");
        assert_eq!(
            validate_brokered_url_policy(&insecure, BrokeredHttpPurpose::CloudLlmEgress)
                .unwrap_err(),
            BrokeredHttpError::UnsupportedScheme
        );
        let alt_port = format!("{https}{first_host}:8443/v1/responses");
        assert_eq!(
            validate_brokered_url_policy(&alt_port, BrokeredHttpPurpose::CloudLlmEgress)
                .unwrap_err(),
            BrokeredHttpError::NonDefaultHttpsPort
        );
        let creds = format!("{https}key:secret@{first_host}/v1/responses");
        assert_eq!(
            validate_brokered_url_policy(&creds, BrokeredHttpPurpose::CloudLlmEgress).unwrap_err(),
            BrokeredHttpError::EmbeddedCredentials
        );
        let ip_lit = format!("{https}169.254.169.254/latest/meta-data");
        assert_eq!(
            validate_brokered_url_policy(&ip_lit, BrokeredHttpPurpose::CloudLlmEgress).unwrap_err(),
            BrokeredHttpError::IpLiteralHost
        );
    }
}
