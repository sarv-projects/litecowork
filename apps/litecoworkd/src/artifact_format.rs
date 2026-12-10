//! B-21 Markdown format adapter (007-T03).
//!
//! One daemon-owned Comrak profile validates, canonicalizes, and exports
//! `text/markdown`. Raw HTML and `javascript:` destinations stay inert text in
//! the Markdown AST/output; this adapter never fetches links or executes HTML.

use comrak::{Arena, Options, format_commonmark, parse_document};

/// Pinned engine id; must match the T05 capability matrix Markdown row.
pub(crate) const MARKDOWN_ENGINE_ID: &str = "comrak=0.59.0";

pub(crate) const MAX_MARKDOWN_INPUT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_MARKDOWN_EXPORT_BYTES: usize = 10 * 1024 * 1024;
pub(crate) const MARKDOWN_MEDIA_TYPE: &str = "text/markdown";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FormatError {
    Unsupported,
    ValidationFailed,
    RoundTripMismatch,
    TooLarge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ValidationReport {
    pub media_type: String,
    pub engine_id: &'static str,
    pub byte_len: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CanonicalBlob {
    pub media_type: String,
    pub engine_id: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExportFormat {
    TextMarkdown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExportedBlob {
    pub media_type: String,
    pub engine_id: &'static str,
    pub bytes: Vec<u8>,
}

pub(crate) trait ArtifactFormatAdapter: Send + Sync {
    fn validate(&self, media_type: &str, bytes: &[u8]) -> Result<ValidationReport, FormatError>;
    fn round_trip(&self, bytes: &[u8]) -> Result<CanonicalBlob, FormatError>;
    fn export(&self, bytes: &[u8], target: ExportFormat) -> Result<ExportedBlob, FormatError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MarkdownFormatAdapter;

fn markdown_options<'a>() -> Options<'a> {
    let mut options = Options::default();
    // Approved V1 profile: CommonMark + GFM tables only.
    options.extension.table = true;
    // Keep raw HTML / dangerous link destinations in the Markdown AST as text.
    // We do not HTML-render Artifact bytes; `render.unsafe` stays false.
    options
}

fn normalize_media_type(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase()
}

fn require_utf8(bytes: &[u8]) -> Result<&str, FormatError> {
    if bytes.iter().any(|&b| b == 0) {
        // NUL is not valid Markdown document content for V1 storage.
        return Err(FormatError::ValidationFailed);
    }
    std::str::from_utf8(bytes).map_err(|_| FormatError::ValidationFailed)
}

fn canonicalize_markdown(text: &str) -> Result<String, FormatError> {
    let options = markdown_options();
    let arena = Arena::new();
    let root = parse_document(&arena, text, &options);
    let mut out = String::new();
    format_commonmark(root, &options, &mut out).map_err(|_| FormatError::ValidationFailed)?;
    Ok(out)
}

impl ArtifactFormatAdapter for MarkdownFormatAdapter {
    fn validate(&self, media_type: &str, bytes: &[u8]) -> Result<ValidationReport, FormatError> {
        if normalize_media_type(media_type) != MARKDOWN_MEDIA_TYPE {
            return Err(FormatError::Unsupported);
        }
        if bytes.len() > MAX_MARKDOWN_INPUT_BYTES {
            return Err(FormatError::TooLarge);
        }
        let text = require_utf8(bytes)?;
        // Parse+format must succeed for the approved profile (covers malformed UTF-8
        // sequences already rejected above; NUL and formatter failures → ValidationFailed).
        let _ = canonicalize_markdown(text)?;
        Ok(ValidationReport {
            media_type: MARKDOWN_MEDIA_TYPE.to_owned(),
            engine_id: MARKDOWN_ENGINE_ID,
            byte_len: bytes.len(),
        })
    }

    fn round_trip(&self, bytes: &[u8]) -> Result<CanonicalBlob, FormatError> {
        self.validate(MARKDOWN_MEDIA_TYPE, bytes)?;
        let text = require_utf8(bytes)?;
        let first = canonicalize_markdown(text)?;
        let second = canonicalize_markdown(&first)?;
        if first != second {
            return Err(FormatError::RoundTripMismatch);
        }
        Ok(CanonicalBlob {
            media_type: MARKDOWN_MEDIA_TYPE.to_owned(),
            engine_id: MARKDOWN_ENGINE_ID,
            bytes: first.into_bytes(),
        })
    }

    fn export(&self, bytes: &[u8], target: ExportFormat) -> Result<ExportedBlob, FormatError> {
        match target {
            ExportFormat::TextMarkdown => {
                let canonical = self.round_trip(bytes)?;
                if canonical.bytes.len() > MAX_MARKDOWN_EXPORT_BYTES {
                    return Err(FormatError::TooLarge);
                }
                Ok(ExportedBlob {
                    media_type: MARKDOWN_MEDIA_TYPE.to_owned(),
                    engine_id: MARKDOWN_ENGINE_ID,
                    bytes: canonical.bytes,
                })
            }
        }
    }
}

#[cfg(test)]
#[path = "artifact_format_tests.rs"]
mod artifact_format_tests;
