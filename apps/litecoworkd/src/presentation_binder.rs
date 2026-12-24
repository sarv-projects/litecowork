//! Builds a safe, immutable display companion only after Conversation storage has
//! committed the authoritative semantic AGENT message.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use storage_core::conversation::CommittedConversationAgentResponse;
use storage_core::rich_presentation::{
    CommittedRichPresentation, PublishRichPresentation, RICH_PRESENTATION_MEDIA_TYPE,
    RichPresentationRecord, RichPresentationStore,
};
use storage_core::{BlobRef, ConversationMessageRecord, DomainEvent, EventDraft, StoreError};
use storage_sqlite::{SqliteRichPresentationStore, SqliteWorkspaceStore};

type Publish =
    dyn Fn(PublishRichPresentation) -> Result<CommittedRichPresentation, StoreError> + Send + Sync;

#[derive(Clone)]
pub struct PresentationBinder {
    publish: Arc<Publish>,
    dropped: Arc<AtomicU64>,
}

impl PresentationBinder {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        let publisher = SqliteRichPresentationStore::new(store);
        Self::from_publisher(move |request| publisher.publish_rich_presentation(request))
    }

    #[cfg(test)]
    fn with_publisher(
        publish: impl Fn(PublishRichPresentation) -> Result<CommittedRichPresentation, StoreError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self::from_publisher(publish)
    }

    fn from_publisher(
        publish: impl Fn(PublishRichPresentation) -> Result<CommittedRichPresentation, StoreError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            publish: Arc::new(publish),
            dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Publish a companion from the exact result returned by the semantic commit.
    /// Any error is intentionally content-free and cannot change Conversation truth.
    pub fn bind_after_commit(
        &self,
        principal_id: &str,
        committed: &CommittedConversationAgentResponse,
    ) -> Option<CommittedRichPresentation> {
        if committed.turn.turn_id != committed.message.turn_id.as_deref().unwrap_or_default()
            || committed.turn.agent_session_id.as_deref()
                != Some(committed.session.agent_session_id.as_str())
            || committed.session.status != "CLOSED"
            || committed.session.scope_kind != "CONVERSATION"
            || committed.session.workspace_id != committed.message_event.workspace_id
            || committed.session.conversation_id.as_deref()
                != Some(committed.message.conversation_id.as_str())
            || committed.session.conversation_turn_id.as_deref()
                != Some(committed.turn.turn_id.as_str())
        {
            self.note_dropped();
            return None;
        }
        let request = match build_publish_request(
            principal_id,
            &committed.message,
            &committed.session.agent_session_id,
            &committed.message_event,
        ) {
            Ok(Some(request)) => request,
            Ok(None) => return None,
            Err(()) => {
                self.note_dropped();
                return None;
            }
        };
        self.publish_request(request)
    }

    fn publish_request(
        &self,
        request: PublishRichPresentation,
    ) -> Option<CommittedRichPresentation> {
        match (self.publish)(request) {
            Ok(committed) => Some(committed),
            Err(_) => {
                self.note_dropped();
                None
            }
        }
    }

    pub fn dropped_publications(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn note_dropped(&self) {
        let _ = self
            .dropped
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_add(1))
            });
    }
}

fn build_publish_request(
    principal_id: &str,
    message: &ConversationMessageRecord,
    producer_agent_session_id: &str,
    source_event: &DomainEvent,
) -> Result<Option<PublishRichPresentation>, ()> {
    if principal_id.trim().is_empty()
        || producer_agent_session_id.trim().is_empty()
        || message.role != "AGENT"
        || message.turn_id.as_deref().is_none_or(str::is_empty)
        || message.agent_session_id.as_deref() != Some(producer_agent_session_id)
        || message.conversation_id != source_event.entity_id
        || source_event.entity_type != "Conversation"
        || source_event.event_type != "conversation.message.added.v1"
        || source_event.payload["message_id"] != message.message_id
    {
        return Err(());
    }

    let content = message.content.as_array().ok_or(())?;
    let text = content
        .iter()
        .filter(|block| block["kind"] == "TEXT")
        .map(|block| block["text"].as_str().ok_or(()))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    if text.len() > domain_presentation::MAX_SEMANTIC_BYTES || !message.resource_refs.is_array() {
        return Ok(None);
    }

    let tables = domain_presentation::extract_semantic_markdown_tables(&text);
    let callouts = extract_semantic_callouts(&text, &tables);
    let sections = extract_semantic_heading_sections(&text, &tables, &callouts);
    if tables.is_empty() && callouts.is_empty() && sections.len() < 2 {
        return Ok(None);
    }

    let semantic_content_digest = digest_json(&json!({
        "content": message.content,
        "resource_refs": message.resource_refs,
    }))?;
    let (root_blocks, block_provenance) =
        source_bound_blocks(&text, &tables, &callouts, &sections)?;
    if root_blocks.is_empty() || block_provenance.len() > 200 {
        return Ok(None);
    }

    let identity_digest = digest_json(&json!({
        "workspace_id": source_event.workspace_id,
        "conversation_id": message.conversation_id,
        "message_id": message.message_id,
    }))?;
    let presentation_id = format!(
        "presentation-{}",
        identity_digest.trim_start_matches("sha256:")
    );
    let event_id = format!(
        "event-rich-presentation-{}",
        identity_digest.trim_start_matches("sha256:")
    );
    let document = json!({
        "schema_version": 1,
        "renderer_contract_version": 1,
        "presentation_id": presentation_id,
        "message_id": message.message_id,
        "semantic_content_digest": semantic_content_digest,
        "root_blocks": root_blocks,
        "block_provenance": block_provenance,
    });
    let canonical_document = serde_json_canonicalizer::to_vec(&document).map_err(|_| ())?;
    if canonical_document.is_empty()
        || canonical_document.len() > domain_presentation::MAX_DOCUMENT_BYTES
    {
        return Ok(None);
    }
    let document_digest = sha256_digest(&canonical_document);
    domain_presentation::validate_document(
        domain_presentation::ValidationContext {
            schema_version: 1,
            renderer_contract_version: 1,
            presentation_id: &presentation_id,
            message_id: &message.message_id,
            semantic_content_digest: &semantic_content_digest,
            document_digest: &document_digest,
            document_size_bytes: canonical_document.len() as u64,
            semantic_text: &text,
        },
        &canonical_document,
    )
    .map_err(|_| ())?;

    let document_size_bytes = canonical_document.len() as u64;
    let record = RichPresentationRecord {
        presentation_id: presentation_id.clone(),
        workspace_id: source_event.workspace_id.clone(),
        conversation_id: message.conversation_id.clone(),
        message_id: message.message_id.clone(),
        schema_version: 1,
        renderer_contract_version: 1,
        semantic_content_digest: semantic_content_digest.clone(),
        document_ref: BlobRef {
            digest: document_digest.clone(),
            size_bytes: document_size_bytes,
            media_type: RICH_PRESENTATION_MEDIA_TYPE.to_owned(),
        },
        document_digest: document_digest.clone(),
        document_size_bytes,
        producer_agent_session_id: Some(producer_agent_session_id.to_owned()),
        host_instruction_digest: None,
        host_skill_refs: Vec::new(),
        created_at: message.created_at.clone(),
        version: 1,
    };
    let event = EventDraft {
        event_id,
        workspace_id: record.workspace_id.clone(),
        entity_type: "RichPresentation".to_owned(),
        entity_id: presentation_id,
        origin_runtime_id: source_event.origin_runtime_id.clone(),
        entity_revision: 1,
        hlc_timestamp: source_event.hlc_timestamp.clone(),
        correlation_id: source_event.correlation_id.clone(),
        causation_id: Some(source_event.event_id.clone()),
        schema_version: 1,
        event_type: "rich.presentation.published.v1".to_owned(),
        payload: json!({
            "presentation_id": record.presentation_id,
            "conversation_id": record.conversation_id,
            "message_id": record.message_id,
            "schema_version": record.schema_version,
            "renderer_contract_version": record.renderer_contract_version,
            "semantic_content_digest": record.semantic_content_digest,
            "document_digest": record.document_digest,
            "document_size_bytes": record.document_size_bytes,
            "host_skill_refs": record.host_skill_refs,
            "aggregate_version": 1,
        }),
        recorded_at: record.created_at.clone(),
    };
    Ok(Some(PublishRichPresentation {
        principal_id: principal_id.to_owned(),
        presentation: record,
        canonical_document,
        event,
    }))
}

#[derive(Clone, Debug)]
struct SemanticCallout {
    start_utf8_byte: usize,
    end_utf8_byte_exclusive: usize,
    tone: &'static str,
    accessible_summary: String,
}

#[derive(Clone, Debug)]
struct SemanticHeadingSection {
    heading_start_utf8_byte: usize,
    body_start_utf8_byte: usize,
    end_utf8_byte_exclusive: usize,
    title: String,
}

fn line_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'\n' {
            end += 1;
        }
        let content_end = if end > start && bytes[end - 1] == b'\r' {
            end - 1
        } else {
            end
        };
        let next = if end < bytes.len() && bytes[end] == b'\n' {
            end + 1
        } else {
            end
        };
        spans.push((start, content_end, &text[start..content_end]));
        start = next;
    }
    spans
}

fn overlaps_any_table(
    start: usize,
    end: usize,
    tables: &[domain_presentation::SemanticMarkdownTable],
) -> bool {
    tables
        .iter()
        .any(|t| start < t.end_utf8_byte_exclusive && end > t.start_utf8_byte)
}

fn callout_tone_for_line(trimmed: &str) -> Option<&'static str> {
    let rest = trimmed.strip_prefix('>')?.trim_start();
    let upper = rest.to_ascii_uppercase();
    if upper.starts_with("[!WARNING]") || upper.starts_with("[!CAUTION]") {
        Some("WARNING")
    } else if upper.starts_with("[!NOTE]")
        || upper.starts_with("[!TIP]")
        || upper.starts_with("[!INFO]")
        || upper.starts_with("[!IMPORTANT]")
    {
        Some("INFO")
    } else {
        None
    }
}

fn extract_semantic_callouts(
    semantic_text: &str,
    tables: &[domain_presentation::SemanticMarkdownTable],
) -> Vec<SemanticCallout> {
    let spans = line_spans(semantic_text);
    let mut callouts = Vec::new();
    let mut i = 0usize;
    let mut in_fence = false;
    while i < spans.len() {
        let (line_start, line_end, line) = spans[i];
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if !in_fence {
            if let Some(tone) = callout_tone_for_line(trimmed) {
                let mut block_end = line_end;
                let mut j = i + 1;
                while j < spans.len() && spans[j].2.trim_start().starts_with('>') {
                    block_end = spans[j].1;
                    j += 1;
                }
                if !overlaps_any_table(line_start, block_end, tables)
                    && trimmed.encode_utf16().count() <= 1_000
                    && !trimmed.contains('\0')
                {
                    callouts.push(SemanticCallout {
                        start_utf8_byte: line_start,
                        end_utf8_byte_exclusive: block_end,
                        tone,
                        accessible_summary: trimmed.to_owned(),
                    });
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    callouts
}

fn extract_semantic_heading_sections(
    semantic_text: &str,
    tables: &[domain_presentation::SemanticMarkdownTable],
    callouts: &[SemanticCallout],
) -> Vec<SemanticHeadingSection> {
    let spans = line_spans(semantic_text);
    let mut headings: Vec<(usize, usize, String)> = Vec::new();
    let mut in_fence = false;
    for (idx, (line_start, line_end, line)) in spans.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let title_opt = trimmed
            .strip_prefix("## ")
            .or_else(|| trimmed.strip_prefix("### "))
            .map(str::trim)
            .filter(|t| !t.is_empty() && t.encode_utf16().count() <= 300 && !t.contains('\0'));
        if let Some(title) = title_opt {
            if overlaps_any_table(*line_start, *line_end, tables)
                || callouts
                    .iter()
                    .any(|c| *line_start < c.end_utf8_byte_exclusive && *line_end > c.start_utf8_byte)
            {
                continue;
            }
            let body_start = if idx + 1 < spans.len() {
                spans[idx + 1].0
            } else {
                semantic_text.len()
            };
            headings.push((*line_start, body_start, title.to_owned()));
        }
    }
    if headings.len() < 2 || headings.len() > 20 {
        return Vec::new();
    }
    let mut sections = Vec::with_capacity(headings.len());
    for (idx, (heading_start, body_start, title)) in headings.iter().enumerate() {
        let section_end = if idx + 1 < headings.len() {
            headings[idx + 1].0
        } else {
            semantic_text.len()
        };
        if *body_start >= section_end
            || semantic_text[*body_start..section_end].trim().is_empty()
        {
            return Vec::new();
        }
        sections.push(SemanticHeadingSection {
            heading_start_utf8_byte: *heading_start,
            body_start_utf8_byte: *body_start,
            end_utf8_byte_exclusive: section_end,
            title: title.clone(),
        });
    }
    sections
}

enum InlineSpan<'a> {
    Table(&'a domain_presentation::SemanticMarkdownTable),
    Callout(&'a SemanticCallout),
}

impl<'a> InlineSpan<'a> {
    fn start(&self) -> usize {
        match self {
            Self::Table(t) => t.start_utf8_byte,
            Self::Callout(c) => c.start_utf8_byte,
        }
    }
    fn end(&self) -> usize {
        match self {
            Self::Table(t) => t.end_utf8_byte_exclusive,
            Self::Callout(c) => c.end_utf8_byte_exclusive,
        }
    }
}

fn build_range_blocks(
    semantic_text: &str,
    range_start: usize,
    range_end: usize,
    tables: &[domain_presentation::SemanticMarkdownTable],
    callouts: &[SemanticCallout],
    path_prefix: &str,
    provenance: &mut Vec<Value>,
) -> Result<Vec<Value>, ()> {
    let mut spans: Vec<InlineSpan<'_>> = Vec::new();
    for table in tables {
        if table.start_utf8_byte >= range_start && table.end_utf8_byte_exclusive <= range_end {
            spans.push(InlineSpan::Table(table));
        }
    }
    for callout in callouts {
        if callout.start_utf8_byte >= range_start && callout.end_utf8_byte_exclusive <= range_end {
            spans.push(InlineSpan::Callout(callout));
        }
    }
    spans.sort_by_key(InlineSpan::start);

    let mut blocks = Vec::new();
    let mut cursor = range_start;
    for span in spans {
        let start = span.start();
        let end = span.end();
        if start < cursor
            || end <= start
            || end > range_end
            || !semantic_text.is_char_boundary(start)
            || !semantic_text.is_char_boundary(end)
        {
            return Err(());
        }
        if cursor < start {
            push_text_slice(
                semantic_text,
                cursor,
                start,
                path_prefix,
                &mut blocks,
                provenance,
            );
        }
        let block_index = blocks.len();
        let block_path = format!("{path_prefix}/{block_index}");
        match span {
            InlineSpan::Table(table) => {
                blocks.push(json!({
                    "kind": "TABLE",
                    "headers": table.headers,
                    "rows": table.rows,
                }));
            }
            InlineSpan::Callout(callout) => {
                blocks.push(json!({
                    "kind": "CALLOUT",
                    "tone": callout.tone,
                    "source": {
                        "start_utf8_byte": callout.start_utf8_byte,
                        "end_utf8_byte_exclusive": callout.end_utf8_byte_exclusive,
                        "slice_digest": sha256_digest(
                            &semantic_text.as_bytes()[callout.start_utf8_byte..callout.end_utf8_byte_exclusive]
                        ),
                    },
                    "accessible_summary": callout.accessible_summary,
                }));
            }
        }
        provenance.push(semantic_provenance_at(block_path));
        cursor = end;
    }
    if cursor < range_end {
        push_text_slice(
            semantic_text,
            cursor,
            range_end,
            path_prefix,
            &mut blocks,
            provenance,
        );
    }
    Ok(blocks)
}

fn source_bound_blocks(
    semantic_text: &str,
    tables: &[domain_presentation::SemanticMarkdownTable],
    callouts: &[SemanticCallout],
    sections: &[SemanticHeadingSection],
) -> Result<(Vec<Value>, Vec<Value>), ()> {
    let mut blocks = Vec::new();
    let mut provenance = Vec::new();
    if sections.len() < 2 {
        blocks = build_range_blocks(
            semantic_text,
            0,
            semantic_text.len(),
            tables,
            callouts,
            "",
            &mut provenance,
        )?;
        return Ok((blocks, provenance));
    }

    let first_heading_start = sections[0].heading_start_utf8_byte;
    if first_heading_start > 0 {
        blocks = build_range_blocks(
            semantic_text,
            0,
            first_heading_start,
            tables,
            callouts,
            "",
            &mut provenance,
        )?;
    }

    let layout_index = blocks.len();
    let layout_path = format!("/{layout_index}");
    provenance.push(semantic_provenance_at(layout_path.clone()));
    let mut cards = Vec::with_capacity(sections.len());
    for (card_idx, section) in sections.iter().enumerate() {
        let card_path = format!("{layout_path}/children/{card_idx}");
        provenance.push(semantic_provenance_at(card_path.clone()));
        let child_prefix = format!("{card_path}/children");
        let children = build_range_blocks(
            semantic_text,
            section.body_start_utf8_byte,
            section.end_utf8_byte_exclusive,
            tables,
            callouts,
            &child_prefix,
            &mut provenance,
        )?;
        if children.len() > 20 {
            return Err(());
        }
        cards.push(json!({
            "kind": "CARD",
            "title": section.title,
            "children": children,
        }));
    }
    blocks.push(json!({
        "kind": "LAYOUT",
        "layout": "STACK",
        "children": cards,
    }));
    Ok((blocks, provenance))
}

fn push_text_slice(
    semantic_text: &str,
    start: usize,
    end: usize,
    path_prefix: &str,
    blocks: &mut Vec<Value>,
    provenance: &mut Vec<Value>,
) {
    if start >= end {
        return;
    }
    let index = blocks.len();
    blocks.push(json!({
        "kind": "TEXT_SLICE",
        "source": {
            "start_utf8_byte": start,
            "end_utf8_byte_exclusive": end,
            "slice_digest": sha256_digest(&semantic_text.as_bytes()[start..end]),
        }
    }));
    provenance.push(semantic_provenance_at(format!("{path_prefix}/{index}")));
}

fn semantic_provenance_at(block_path: String) -> Value {
    json!({
        "block_path": block_path,
        "origin": "SEMANTIC_MESSAGE",
        "resource_refs": [],
        "artifact_refs": [],
        "evidence_refs": [],
        "verification_refs": [],
    })
}

fn digest_json(value: &Value) -> Result<String, ()> {
    let bytes = serde_json_canonicalizer::to_vec(value).map_err(|_| ())?;
    Ok(sha256_digest(&bytes))
}

fn sha256_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;
    use storage_core::{AggregateStateRef, BlobRef};

    const AT: &str = "2026-11-25T12:00:00.000000000Z";

    fn source() -> (ConversationMessageRecord, DomainEvent) {
        let text = "Revenue snapshot 🌍\n\n| Month | Revenue |\n| --- | --- |\n| Jan | 12 |\n| Feb | 18 |\n\nSource: committed rows.";
        let message = ConversationMessageRecord {
            message_id: "message-binder".into(),
            conversation_id: "conversation-binder".into(),
            author: json!({"kind":"AGENT","agent_binding_id":"binding"}),
            role: "AGENT".into(),
            agent_session_id: Some("session-binder".into()),
            agent_binding_id: Some("binding".into()),
            turn_id: Some("turn-binder".into()),
            content: json!([{"kind":"TEXT","text":text}]),
            resource_refs: json!([]),
            source_channel_ref: None,
            created_at: AT.into(),
        };
        let event = DomainEvent {
            event_id: "event-message-binder".into(),
            workspace_id: "workspace-binder".into(),
            entity_type: "Conversation".into(),
            entity_id: "conversation-binder".into(),
            origin_runtime_id: "runtime-binder".into(),
            origin_sequence: 1,
            entity_revision: 1,
            hlc_timestamp: AT.into(),
            correlation_id: "correlation-binder".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.message.added.v1".into(),
            payload: json!({"message_id":"message-binder"}),
            aggregate_state_ref: AggregateStateRef {
                blob: BlobRef {
                    digest:
                        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                            .into(),
                    size_bytes: 1,
                    media_type: "application/json".into(),
                },
                entity_revision: 1,
                record_schema_version: 1,
            },
            recorded_at: AT.into(),
            payload_digest:
                "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        };
        (message, event)
    }

    fn candidate() -> PublishRichPresentation {
        let (message, event) = source();
        build_publish_request("owner-binder", &message, "session-binder", &event)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn derives_exact_table_and_retains_surrounding_committed_text() {
        let request = candidate();
        let document: Value = serde_json::from_slice(&request.canonical_document).unwrap();
        let roots = document["root_blocks"].as_array().unwrap();
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[0]["kind"], "TEXT_SLICE");
        assert_eq!(roots[1]["kind"], "TABLE");
        assert_eq!(roots[1]["headers"], json!(["Month", "Revenue"]));
        assert_eq!(roots[1]["rows"], json!([["Jan", "12"], ["Feb", "18"]]));
        assert_eq!(roots[2]["kind"], "TEXT_SLICE");
        assert_eq!(document["renderer_contract_version"], 1);
        assert!(roots.iter().all(|block| block["kind"] != "CHART"));
        assert!(
            request
                .event
                .event_id
                .starts_with("event-rich-presentation-")
        );
    }

    #[test]
    fn publish_failure_is_counted_and_does_not_expose_semantic_text() {
        let observed = Arc::new(Mutex::new(None));
        let capture = Arc::clone(&observed);
        let binder = PresentationBinder::with_publisher(move |request| {
            *capture.lock().unwrap() = Some(request.presentation.message_id.clone());
            Err(StoreError::NotFound)
        });
        assert!(binder.publish_request(candidate()).is_none());
        assert_eq!(binder.dropped_publications(), 1);
        assert_eq!(*observed.lock().unwrap(), Some("message-binder".into()));
    }

    #[test]
    fn answers_without_supported_tables_do_not_create_or_count_a_presentation() {
        let (mut message, event) = source();
        message.content = json!([{"kind":"TEXT","text":"A complete prose-only answer."}]);
        assert!(
            build_publish_request("owner-binder", &message, "session-binder", &event)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn derives_source_bound_callouts_with_exact_tones_and_validation() {
        let (mut message, event) = source();
        let text = "Status update.\n\n> [!WARNING] Disk space is below 10%.\n> Free up space before archiving.\n\n> [!NOTE] Backups remain intact.";
        message.content = json!([{"kind":"TEXT","text":text}]);
        let request = build_publish_request("owner-binder", &message, "session-binder", &event)
            .unwrap()
            .expect("callout presentation must publish");
        let document: Value = serde_json::from_slice(&request.canonical_document).unwrap();
        let roots = document["root_blocks"].as_array().unwrap();
        let callouts: Vec<&Value> = roots.iter().filter(|b| b["kind"] == "CALLOUT").collect();
        assert_eq!(callouts.len(), 2);
        assert_eq!(callouts[0]["tone"], "WARNING");
        assert_eq!(callouts[1]["tone"], "INFO");
    }

    #[test]
    fn derives_layout_and_cards_with_nested_table_and_callout_provenance() {
        let (mut message, event) = source();
        let text = "Executive summary.\n\n## Findings\n\n| Metric | Value |\n| --- | --- |\n| Latency | 12 |\n\n## Risks\n\n> [!CAUTION] Lease expiry is tight.";
        message.content = json!([{"kind":"TEXT","text":text}]);
        let request = build_publish_request("owner-binder", &message, "session-binder", &event)
            .unwrap()
            .expect("multi-section card layout presentation must publish");
        let document: Value = serde_json::from_slice(&request.canonical_document).unwrap();
        let roots = document["root_blocks"].as_array().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0]["kind"], "TEXT_SLICE");
        assert_eq!(roots[1]["kind"], "LAYOUT");
        assert_eq!(roots[1]["layout"], "STACK");
        let cards = roots[1]["children"].as_array().unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["kind"], "CARD");
        assert_eq!(cards[0]["title"], "Findings");
        assert_eq!(cards[1]["kind"], "CARD");
        assert_eq!(cards[1]["title"], "Risks");
    }
}
