//! Declared V1 Artifact format capability matrix (007-T05).
//!
//! One daemon-owned table drives view/edit/export/compare. Clients that ignore
//! the matrix still hit `UNSUPPORTED_MEDIA_TYPE` on write routes that consult it.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum CapabilityLevel {
    Supported,
    ReadOnly,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct FormatCapability {
    pub media_type: String,
    pub view: CapabilityLevel,
    pub edit: CapabilityLevel,
    pub export: CapabilityLevel,
    pub compare: CapabilityLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_id: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct FormatCapabilityMatrix {
    pub revision: &'static str,
    pub capabilities: Vec<FormatCapability>,
}

/// Normalize media-type parameters/case to the matrix key (type/subtype only, lowercased).
pub(crate) fn normalize_media_type(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn capability_for_media_type(raw: &str) -> FormatCapability {
    let media_type = normalize_media_type(raw);
    match media_type.as_str() {
        "text/markdown" => FormatCapability {
            media_type,
            view: CapabilityLevel::Supported,
            edit: CapabilityLevel::Supported,
            export: CapabilityLevel::Supported,
            compare: CapabilityLevel::Supported,
            engine_id: Some("comrak=0.59.0"),
        },
        "application/vnd.litecowork.saved-view+json" => FormatCapability {
            media_type,
            view: CapabilityLevel::Supported,
            edit: CapabilityLevel::Unsupported,
            export: CapabilityLevel::Unsupported,
            compare: CapabilityLevel::Unsupported,
            // schema_version=1; RichPresentation renderer_contract_version allowlist 1|2
            engine_id: Some("saved-view-schema=1;rich-presentation-renderer=1|2"),
        },
        "text/plain" => FormatCapability {
            media_type,
            view: CapabilityLevel::Supported,
            edit: CapabilityLevel::Supported,
            export: CapabilityLevel::Unsupported,
            compare: CapabilityLevel::Supported,
            engine_id: None,
        },
        "text/csv" | "text/tab-separated-values" | "application/json" | "application/xml"
        | "text/xml" | "application/yaml" | "text/yaml" => FormatCapability {
            media_type,
            view: CapabilityLevel::ReadOnly,
            edit: CapabilityLevel::Unsupported,
            export: CapabilityLevel::Unsupported,
            compare: CapabilityLevel::Supported,
            engine_id: None,
        },
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            FormatCapability {
                media_type,
                view: CapabilityLevel::Unsupported,
                edit: CapabilityLevel::Unsupported,
                export: CapabilityLevel::Unsupported,
                compare: CapabilityLevel::Unsupported,
                engine_id: None,
            }
        }
        "application/pdf" => FormatCapability {
            media_type,
            view: CapabilityLevel::Unsupported,
            edit: CapabilityLevel::Unsupported,
            export: CapabilityLevel::Unsupported,
            compare: CapabilityLevel::Unsupported,
            engine_id: None,
        },
        _ => FormatCapability {
            media_type,
            view: CapabilityLevel::Unsupported,
            edit: CapabilityLevel::Unsupported,
            export: CapabilityLevel::Unsupported,
            compare: CapabilityLevel::Unsupported,
            engine_id: None,
        },
    }
}

pub(crate) fn v1_format_capability_matrix() -> FormatCapabilityMatrix {
    FormatCapabilityMatrix {
        revision: "007-v1-matrix-1",
        capabilities: vec![
            capability_for_media_type("text/markdown"),
            capability_for_media_type("application/vnd.litecowork.saved-view+json"),
            capability_for_media_type("text/plain"),
            capability_for_media_type("text/csv"),
            capability_for_media_type("application/json"),
            capability_for_media_type("application/xml"),
            capability_for_media_type("application/yaml"),
            capability_for_media_type(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            capability_for_media_type(
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            capability_for_media_type(
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
            capability_for_media_type("application/pdf"),
            capability_for_media_type("application/octet-stream"),
        ],
    }
}

pub(crate) fn require_edit_supported(media_type: &str) -> Result<(), StatusCode> {
    if capability_for_media_type(media_type).edit == CapabilityLevel::Supported {
        Ok(())
    } else {
        Err(StatusCode::UNSUPPORTED_MEDIA_TYPE)
    }
}

pub(crate) fn require_export_supported(media_type: &str) -> Result<(), StatusCode> {
    if capability_for_media_type(media_type).export == CapabilityLevel::Supported {
        Ok(())
    } else {
        Err(StatusCode::UNSUPPORTED_MEDIA_TYPE)
    }
}

pub(crate) async fn get_artifact_format_capabilities() -> Response {
    let mut response = Json(v1_format_capability_matrix()).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response
}

#[cfg(test)]
mod artifact_capabilities_tests {
    use super::*;

    #[test]
    fn artifact_capabilities_office_and_pdf_are_unsupported_for_edit_and_export() {
        for media in [
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/pdf",
            "application/PDF",
        ] {
            let row = capability_for_media_type(media);
            assert_eq!(row.edit, CapabilityLevel::Unsupported);
            assert_eq!(row.export, CapabilityLevel::Unsupported);
            assert_eq!(row.compare, CapabilityLevel::Unsupported);
            assert!(
                matches!(row.view, CapabilityLevel::Unsupported | CapabilityLevel::ReadOnly),
                "{media} view must not claim edit"
            );
        }
    }

    #[test]
    fn artifact_capabilities_normalize_media_type_parameters_and_case() {
        let a = capability_for_media_type("Text/Markdown; charset=utf-8");
        let b = capability_for_media_type("text/markdown");
        assert_eq!(a.media_type, "text/markdown");
        assert_eq!(a.edit, CapabilityLevel::Supported);
        assert_eq!(a.export, CapabilityLevel::Supported);
        assert_eq!(a.engine_id, b.engine_id);
    }

    #[test]
    fn artifact_capabilities_refuse_edit_export_for_unsupported_types() {
        assert_eq!(
            require_edit_supported("application/pdf"),
            Err(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        );
        assert_eq!(
            require_export_supported("text/plain"),
            Err(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        );
        assert_eq!(require_edit_supported("text/plain"), Ok(()));
        assert_eq!(require_export_supported("text/markdown"), Ok(()));
    }

    #[test]
    fn artifact_capabilities_pins_markdown_and_saved_view_engines() {
        let md = capability_for_media_type("text/markdown");
        assert_eq!(md.engine_id, Some("comrak=0.59.0"));
        let sv = capability_for_media_type("application/vnd.litecowork.saved-view+json");
        assert_eq!(
            sv.engine_id,
            Some("saved-view-schema=1;rich-presentation-renderer=1|2")
        );
        assert_eq!(sv.edit, CapabilityLevel::Unsupported);
        assert_eq!(sv.export, CapabilityLevel::Unsupported);
        assert_eq!(v1_format_capability_matrix().revision, "007-v1-matrix-1");
    }
}
