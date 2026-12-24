//! Wave 5 Quick Win (`NG-P1-11`): Deterministic secret & credential redaction engine
//! for daemon logs, tool outputs, and diagnostic bundles.

use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RedactionSummary {
    pub redacted_text: String,
    pub replacements: usize,
}

const TOKEN_PREFIXES: &[(&str, &str)] = &[
    ("sk-ant-", "ANTHROPIC_KEY"),
    ("sk-proj-", "OPENAI_KEY"),
    ("sk-", "API_KEY"),
    ("ghp_", "GITHUB_TOKEN"),
    ("gho_", "GITHUB_TOKEN"),
    ("ghu_", "GITHUB_TOKEN"),
    ("ghs_", "GITHUB_TOKEN"),
    ("github_pat_", "GITHUB_TOKEN"),
    ("AIza", "GOOGLE_API_KEY"),
    ("AKIA", "AWS_ACCESS_KEY"),
    ("xoxb-", "SLACK_TOKEN"),
    ("xoxp-", "SLACK_TOKEN"),
];

const SENSITIVE_ASSIGNMENT_KEYS: &[&str] = &[
    "API_KEY",
    "ACCESS_TOKEN",
    "REFRESH_TOKEN",
    "AUTH_TOKEN",
    "SECRET",
    "CLIENT_SECRET",
    "PASSWORD",
    "PASSWD",
    "PRIVATE_KEY",
    "WINDSURF_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
];

/// Scrub known secret prefixes, PEM private key blocks, `Bearer <token>` headers,
/// and `KEY=VALUE` secret assignments from arbitrary text.
pub(crate) fn redact_text(input: &str) -> RedactionSummary {
    let mut text = input.to_owned();
    let mut replacements = 0usize;

    // 1. Scrub PEM private key blocks first.
    while let (Some(begin), Some(end_rel)) = (
        text.find("-----BEGIN "),
        text.find("-----END "),
    ) {
        if end_rel <= begin {
            break;
        }
        let after_end = match text[end_rel..].find("-----") {
            Some(first) => {
                let tail_start = end_rel + first + 5;
                match text[tail_start..].find("-----") {
                    Some(second) => tail_start + second + 5,
                    None => text.len(),
                }
            }
            None => text.len(),
        };
        let block = &text[begin..after_end];
        if block.contains("PRIVATE KEY") {
            text.replace_range(begin..after_end, "[REDACTED:PEM_PRIVATE_KEY]");
            replacements += 1;
        } else {
            break;
        }
    }

    // 2. Scrub Bearer tokens (`Bearer <token>`).
    let (after_bearer, bearer_count) = redact_bearer_tokens(&text);
    text = after_bearer;
    replacements += bearer_count;

    // 3. Scrub known API key / token prefixes.
    for &(prefix, label) in TOKEN_PREFIXES {
        let (next, count) = redact_prefixed_tokens(&text, prefix, label);
        text = next;
        replacements += count;
    }

    // 4. Scrub `SENSITIVE_KEY=value` assignments line-by-line.
    let mut out_lines = Vec::new();
    for line in text.split('\n') {
        if let Some((lhs, rhs)) = line.split_once('=') {
            let key_upper = lhs
                .trim()
                .trim_start_matches("export ")
                .trim()
                .to_ascii_uppercase();
            let rhs_trimmed = rhs.trim();
            let is_sensitive_key = SENSITIVE_ASSIGNMENT_KEYS
                .iter()
                .any(|k| key_upper == *k || key_upper.ends_with(&format!("_{k}")));
            if is_sensitive_key
                && !rhs_trimmed.is_empty()
                && !rhs_trimmed.starts_with("[REDACTED:")
            {
                out_lines.push(format!("{lhs}=[REDACTED:SECRET_VALUE]"));
                replacements += 1;
                continue;
            }
        }
        out_lines.push(line.to_owned());
    }

    RedactionSummary {
        redacted_text: out_lines.join("\n"),
        replacements,
    }
}

/// Scrub sensitive values from an environment-variable map before logging or diagnostics.
pub(crate) fn redact_env_map(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in env {
        let upper = k.to_ascii_uppercase();
        let is_sensitive = SENSITIVE_ASSIGNMENT_KEYS
            .iter()
            .any(|needle| upper.contains(needle));
        if is_sensitive {
            out.insert(k.clone(), "[REDACTED:ENV_SECRET]".to_owned());
        } else {
            out.insert(k.clone(), redact_text(v).redacted_text);
        }
    }
    out
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

fn redact_bearer_tokens(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let marker = "Bearer ";
    while i < input.len() {
        if input[i..].starts_with(marker) {
            let tok_start = i + marker.len();
            let mut tok_end = tok_start;
            while tok_end < bytes.len() && is_token_char(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end - tok_start >= 12 {
                out.push_str("Bearer [REDACTED:BEARER_TOKEN]");
                count += 1;
                i = tok_end;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    (out, count)
}

fn redact_prefixed_tokens(input: &str, prefix: &str, label: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < input.len() {
        if input[i..].starts_with(prefix) {
            let preceded_by_token = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'-'));
            if !preceded_by_token {
                let mut end = i + prefix.len();
                while end < bytes.len() && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end - i >= prefix.len() + 12 {
                    out.push_str(&format!("[REDACTED:{label}]"));
                    count += 1;
                    i = end;
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_bearer_pem_and_assignments_without_corrupting_benign_text() {
        let sample = concat!(
            "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abc.def\n",
            "key=sk-proj-1234567890abcdef123456\n",
            "gh=ghp_1234567890abcdef1234567890\n",
            "WINDSURF_API_KEY=ws_live_secret_value\n",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n",
            "normal log line: status=200 ok\n"
        );
        let result = redact_text(sample);
        assert!(result.replacements >= 5);
        assert!(!result.redacted_text.contains("eyJhbGci"));
        assert!(!result.redacted_text.contains("sk-proj-"));
        assert!(!result.redacted_text.contains("ghp_123456"));
        assert!(!result.redacted_text.contains("ws_live_secret_value"));
        assert!(!result.redacted_text.contains("MIIEowIBAAKCAQEA"));
        assert!(result.redacted_text.contains("[REDACTED:PEM_PRIVATE_KEY]"));
        assert!(result.redacted_text.contains("normal log line: status=200 ok"));
    }

    #[test]
    fn redact_env_map_scrubs_sensitive_keys_and_preserves_benign_keys() {
        let mut env = BTreeMap::new();
        env.insert("PATH".to_owned(), "/usr/bin".to_owned());
        env.insert("OPENAI_API_KEY".to_owned(), "sk-1234567890abcdef1234".to_owned());
        let clean = redact_env_map(&env);
        assert_eq!(clean.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(
            clean.get("OPENAI_API_KEY").map(String::as_str),
            Some("[REDACTED:ENV_SECRET]")
        );
    }
}
