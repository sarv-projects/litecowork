use super::*;

#[test]
fn artifact_format_engine_id_matches_capability_matrix_pin() {
    assert_eq!(MARKDOWN_ENGINE_ID, "comrak=0.59.0");
}

#[test]
fn artifact_format_round_trip_is_idempotent_for_commonmark_and_gfm_tables() {
    let adapter = MarkdownFormatAdapter;
    let fixtures = [
        "# Title\n\nHello **world**.\n",
        "| a | b |\n| - | - |\n| 1 | 2 |\n",
        "1. one\n2. two\n\n- bullet\n",
        "A `code` span and a [link](https://example.com).\n",
        "> quote\n\n```\nfenced\n```\n",
    ];
    for sample in fixtures {
        let once = adapter
            .round_trip(sample.as_bytes())
            .unwrap_or_else(|e| panic!("round_trip failed for {sample:?}: {e:?}"));
        let twice = adapter
            .round_trip(&once.bytes)
            .unwrap_or_else(|e| panic!("second round_trip failed for {sample:?}: {e:?}"));
        assert_eq!(
            once.bytes, twice.bytes,
            "round_trip(round_trip(x)) must equal round_trip(x) for {sample:?}"
        );
        assert_eq!(once.engine_id, MARKDOWN_ENGINE_ID);
        assert_eq!(once.media_type, MARKDOWN_MEDIA_TYPE);
    }
}

#[test]
fn artifact_format_property_generated_documents_are_byte_stable() {
    let adapter = MarkdownFormatAdapter;
    let headings = ["# H1", "## H2", "### H3"];
    let bodies = [
        "plain text",
        "**bold** and *italic*",
        "`code`",
        "| x | y |\n| - | - |\n| 1 | 2 |",
    ];
    for heading in headings {
        for body in bodies {
            let doc = format!("{heading}\n\n{body}\n");
            let once = adapter.round_trip(doc.as_bytes()).expect("generated round_trip");
            let twice = adapter
                .round_trip(&once.bytes)
                .expect("generated second round_trip");
            assert_eq!(once.bytes, twice.bytes, "doc={doc:?}");
        }
    }
}

#[test]
fn artifact_format_rejects_invalid_utf8_and_nul_as_validation_failed() {
    let adapter = MarkdownFormatAdapter;
    assert_eq!(
        adapter.validate(MARKDOWN_MEDIA_TYPE, &[0xff, 0xfe, 0xfd]),
        Err(FormatError::ValidationFailed)
    );
    assert_eq!(
        adapter.validate(MARKDOWN_MEDIA_TYPE, b"ok\0bad"),
        Err(FormatError::ValidationFailed)
    );
}

#[test]
fn artifact_format_refuses_unsupported_media_type() {
    let adapter = MarkdownFormatAdapter;
    assert_eq!(
        adapter.validate("text/plain", b"hello\n"),
        Err(FormatError::Unsupported)
    );
    assert_eq!(
        adapter.validate("application/pdf", b"%PDF"),
        Err(FormatError::Unsupported)
    );
}

#[test]
fn artifact_format_too_large_input_and_export_bounds() {
    let adapter = MarkdownFormatAdapter;
    let over = vec![b'a'; MAX_MARKDOWN_INPUT_BYTES + 1];
    assert_eq!(
        adapter.validate(MARKDOWN_MEDIA_TYPE, &over),
        Err(FormatError::TooLarge)
    );
    assert_eq!(
        adapter.round_trip(&over),
        Err(FormatError::TooLarge)
    );
    // Export bound is checked after canonicalization; oversized input fails first.
    assert_eq!(
        adapter.export(&over, ExportFormat::TextMarkdown),
        Err(FormatError::TooLarge)
    );
}

#[test]
fn artifact_format_keeps_script_javascript_and_svg_inert_in_markdown() {
    let adapter = MarkdownFormatAdapter;
    let samples = [
        "Text with <script>alert(1)</script> inline.\n",
        "[click](javascript:alert(1))\n",
        "<svg onload=alert(1)></svg>\n",
    ];
    for sample in samples {
        let report = adapter
            .validate(MARKDOWN_MEDIA_TYPE, sample.as_bytes())
            .expect("dangerous markup must still validate as inert Markdown");
        assert_eq!(report.engine_id, MARKDOWN_ENGINE_ID);
        let canonical = adapter
            .round_trip(sample.as_bytes())
            .expect("dangerous markup must round-trip as Markdown text");
        let out = String::from_utf8(canonical.bytes.clone()).expect("utf8");
        // Remains Markdown text — adapter never HTML-executes or strips to empty.
        assert!(
            out.contains("script")
                || out.contains("javascript")
                || out.contains("svg")
                || out.contains("onload"),
            "expected inert markers preserved in {out:?}"
        );
        let exported = adapter
            .export(sample.as_bytes(), ExportFormat::TextMarkdown)
            .expect("export");
        assert_eq!(exported.media_type, MARKDOWN_MEDIA_TYPE);
        assert_eq!(exported.bytes, canonical.bytes);
    }
}

#[test]
fn artifact_format_normalizes_media_type_parameters_on_validate() {
    let adapter = MarkdownFormatAdapter;
    let report = adapter
        .validate("Text/Markdown; charset=utf-8", b"# Hi\n")
        .expect("parameterized media type");
    assert_eq!(report.media_type, MARKDOWN_MEDIA_TYPE);
}
