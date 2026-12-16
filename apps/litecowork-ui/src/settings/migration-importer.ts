/**
 * Privacy-first, zero-network client-side migration importer.
 * Parses ChatGPT conversations.json, Claude conversations.json / memories.json,
 * and OpenClaw / Markdown knowledge exports strictly in-memory on the client.
 */

export type MigrationSourceFormat =
  | "chatgpt-conversations"
  | "claude-conversations"
  | "claude-memories"
  | "openclaw-markdown"
  | "unknown";

export type MigrationItemKind = "conversation" | "memory" | "knowledge-section";

export interface MigrationSample {
  title: string;
  date: string | null;
  excerpt: string;
  itemKind: MigrationItemKind;
  messageCount?: number;
}

export interface MigrationPreview {
  sourceFormat: MigrationSourceFormat;
  sourceLabel: string;
  fileName: string;
  itemCount: number;
  estimatedBytes: number;
  samples: MigrationSample[];
  warnings: string[];
  parsedAt: string;
}

export interface NormalizedExportBundle {
  schemaVersion: "litecowork.migration.v1";
  privacyMode: "local-client-side-only";
  generatedAt: string;
  sourceFormat: MigrationSourceFormat;
  sourceLabel: string;
  fileName: string;
  summary: {
    itemCount: number;
    previewOnly: true;
    includedSamples: number;
    omittedItems: number;
    estimatedBytes: number;
    warningCount: number;
  };
  warnings: string[];
  items: MigrationSample[];
}

const MAX_EXCERPT_LENGTH = 180;
const MAX_PREVIEW_SAMPLES = 25;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function cleanExcerpt(raw: string): string {
  const collapsed = raw.replace(/\s+/g, " ").trim();
  if (collapsed.length <= MAX_EXCERPT_LENGTH) return collapsed;
  return `${collapsed.slice(0, MAX_EXCERPT_LENGTH - 1).trimEnd()}…`;
}

function formatEpochOrIso(value: unknown): string | null {
  if (typeof value === "number" && Number.isFinite(value)) {
    const ms = value > 1e12 ? value : value * 1000;
    const date = new Date(ms);
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }
  if (typeof value === "string" && value.trim()) {
    const date = new Date(value.trim());
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }
  return null;
}

function extractChatGptMapping(mapping: Record<string, unknown>): { messageCount: number; excerpt: string } {
  let messageCount = 0;
  let firstText = "";

  for (const node of Object.values(mapping)) {
    if (!isRecord(node) || !isRecord(node.message)) continue;
    const message = node.message;
    const content = isRecord(message.content) ? message.content : null;
    if (!content) continue;

    let text = "";
    if (Array.isArray(content.parts)) {
      const stringParts = content.parts.filter((part): part is string => typeof part === "string" && part.trim().length > 0);
      text = stringParts.join(" ");
    } else if (typeof content.text === "string") {
      text = content.text;
    }

    const trimmed = text.trim();
    if (!trimmed) continue;
    messageCount += 1;
    if (!firstText) firstText = trimmed;
  }

  return { messageCount, excerpt: cleanExcerpt(firstText) };
}

function parseChatGptConversations(records: unknown[], fileName: string, estimatedBytes: number, parsedAt: string): MigrationPreview {
  const samples: MigrationSample[] = [];
  const warnings: string[] = [];
  let validCount = 0;
  let skippedCount = 0;
  let emptyTextCount = 0;

  for (const entry of records) {
    if (!isRecord(entry) || !isRecord(entry.mapping)) {
      skippedCount += 1;
      continue;
    }
    validCount += 1;
    const title = typeof entry.title === "string" && entry.title.trim() ? entry.title.trim() : "Untitled conversation";
    const date = formatEpochOrIso(entry.create_time ?? entry.update_time);
    const { messageCount, excerpt } = extractChatGptMapping(entry.mapping);
    if (!excerpt) emptyTextCount += 1;
    if (samples.length < MAX_PREVIEW_SAMPLES) {
      samples.push({
        title,
        date,
        excerpt: excerpt || "(No text messages found in mapping)",
        itemKind: "conversation",
        messageCount,
      });
    }
  }

  if (skippedCount > 0) {
    warnings.push(`Skipped ${skippedCount} malformed ChatGPT conversation ${skippedCount === 1 ? "entry" : "entries"}.`);
  }
  if (emptyTextCount > 0) {
    warnings.push(`${emptyTextCount} ${emptyTextCount === 1 ? "conversation had" : "conversations had"} no extractable text content.`);
  }

  return {
    sourceFormat: "chatgpt-conversations",
    sourceLabel: "ChatGPT conversations.json",
    fileName,
    itemCount: validCount,
    estimatedBytes,
    samples,
    warnings,
    parsedAt,
  };
}

function extractClaudeMessageText(message: unknown): string {
  if (!isRecord(message)) return "";
  if (typeof message.text === "string" && message.text.trim()) return message.text.trim();
  if (typeof message.content === "string" && message.content.trim()) return message.content.trim();
  if (Array.isArray(message.content)) {
    const parts = message.content
      .map(block => (isRecord(block) && typeof block.text === "string" ? block.text.trim() : ""))
      .filter(Boolean);
    return parts.join(" ");
  }
  return "";
}

function parseClaudeConversations(records: unknown[], fileName: string, estimatedBytes: number, parsedAt: string): MigrationPreview {
  const samples: MigrationSample[] = [];
  const warnings: string[] = [];
  let validCount = 0;
  let skippedCount = 0;

  for (const entry of records) {
    if (!isRecord(entry) || !Array.isArray(entry.chat_messages)) {
      skippedCount += 1;
      continue;
    }
    validCount += 1;
    const title = typeof entry.name === "string" && entry.name.trim() ? entry.name.trim() : "Untitled Claude conversation";
    const date = formatEpochOrIso(entry.created_at ?? entry.updated_at);
    const texts = entry.chat_messages.map(extractClaudeMessageText).filter(Boolean);
    if (samples.length < MAX_PREVIEW_SAMPLES) {
      samples.push({
        title,
        date,
        excerpt: texts[0] ? cleanExcerpt(texts[0]) : "(No text messages found)",
        itemKind: "conversation",
        messageCount: entry.chat_messages.length,
      });
    }
  }

  if (skippedCount > 0) {
    warnings.push(`Skipped ${skippedCount} malformed Claude conversation ${skippedCount === 1 ? "entry" : "entries"}.`);
  }

  return {
    sourceFormat: "claude-conversations",
    sourceLabel: "Claude conversations.json",
    fileName,
    itemCount: validCount,
    estimatedBytes,
    samples,
    warnings,
    parsedAt,
  };
}

function parseClaudeMemories(records: unknown[], fileName: string, estimatedBytes: number, parsedAt: string): MigrationPreview {
  const samples: MigrationSample[] = [];
  const warnings: string[] = [];
  let validCount = 0;
  let skippedCount = 0;

  for (const entry of records) {
    if (!isRecord(entry)) {
      skippedCount += 1;
      continue;
    }
    const rawText = typeof entry.text === "string" ? entry.text.trim() : typeof entry.content === "string" ? entry.content.trim() : "";
    const uuid = typeof entry.uuid === "string" ? entry.uuid.trim() : "";
    if (!rawText) {
      skippedCount += 1;
      continue;
    }
    validCount += 1;
    const firstLine = rawText.split(/\r?\n/, 1)[0]?.trim() ?? "";
    const title = firstLine.length > 0 && firstLine.length <= 72
      ? firstLine
      : uuid
        ? `Memory ${uuid.slice(0, 8)}`
        : `Memory #${validCount}`;
    const date = formatEpochOrIso(entry.created_at ?? entry.updated_at);
    if (samples.length < MAX_PREVIEW_SAMPLES) {
      samples.push({
        title,
        date,
        excerpt: cleanExcerpt(rawText),
        itemKind: "memory",
      });
    }
  }

  if (skippedCount > 0) {
    warnings.push(`Skipped ${skippedCount} empty or malformed Claude memory ${skippedCount === 1 ? "entry" : "entries"}.`);
  }

  return {
    sourceFormat: "claude-memories",
    sourceLabel: "Claude memories.json",
    fileName,
    itemCount: validCount,
    estimatedBytes,
    samples,
    warnings,
    parsedAt,
  };
}

function extractInlineDate(text: string): string | null {
  const match = text.match(/\b(\d{4}-\d{2}-\d{2})\b/);
  return match ? formatEpochOrIso(match[1]) : null;
}

function parseOpenClawMarkdown(content: string, fileName: string, estimatedBytes: number, parsedAt: string): MigrationPreview {
  const normalized = content.replace(/\r\n/g, "\n");
  const lines = normalized.split("\n");
  const sections: Array<{ title: string; bodyLines: string[] }> = [];
  let current: { title: string; bodyLines: string[] } | null = null;
  const preamble: string[] = [];

  for (const line of lines) {
    const headingMatch = line.match(/^#{1,6}\s+(.+?)\s*#*$/);
    if (headingMatch) {
      if (current) sections.push(current);
      current = { title: headingMatch[1].trim(), bodyLines: [] };
    } else if (current) {
      current.bodyLines.push(line);
    } else if (line.trim()) {
      preamble.push(line);
    }
  }
  if (current) sections.push(current);

  const warnings: string[] = [];
  if (preamble.length > 0 && sections.length > 0) {
    sections.unshift({ title: fileName.replace(/\.(md|txt)$/i, "") || "Overview", bodyLines: preamble });
  }

  if (sections.length === 0) {
    warnings.push("No Markdown headings (#) found; parsed as a single knowledge section.");
    sections.push({
      title: fileName.replace(/\.(md|txt)$/i, "") || "Knowledge Note",
      bodyLines: lines,
    });
  }

  const samples: MigrationSample[] = sections.slice(0, MAX_PREVIEW_SAMPLES).map(section => {
    const body = section.bodyLines.join("\n").trim();
    const date = extractInlineDate(`${section.title}\n${body}`);
    return {
      title: section.title || "Untitled section",
      date,
      excerpt: cleanExcerpt(body || section.title),
      itemKind: "knowledge-section",
    };
  });

  const isOpenClawNamed = /(^|[\\/])(soul|memory)\.md$/i.test(fileName);
  return {
    sourceFormat: "openclaw-markdown",
    sourceLabel: isOpenClawNamed ? `OpenClaw Markdown (${fileName})` : "OpenClaw / Markdown Knowledge Export",
    fileName,
    itemCount: sections.length,
    estimatedBytes,
    samples,
    warnings,
    parsedAt,
  };
}

function extractJsonArray(parsed: unknown): unknown[] | null {
  if (Array.isArray(parsed)) return parsed;
  if (isRecord(parsed)) {
    if (Array.isArray(parsed.conversations)) return parsed.conversations;
    if (Array.isArray(parsed.memories)) return parsed.memories;
  }
  return null;
}

export function parseMigrationInput(content: string, fileName = "export.txt"): MigrationPreview {
  const parsedAt = new Date().toISOString();
  const estimatedBytes = new TextEncoder().encode(content).byteLength;
  const trimmed = content.trim();

  if (!trimmed) {
    return {
      sourceFormat: "unknown",
      sourceLabel: "Empty input",
      fileName,
      itemCount: 0,
      estimatedBytes,
      samples: [],
      warnings: ["Input is empty. Choose or paste a ChatGPT, Claude, or Markdown export file."],
      parsedAt,
    };
  }

  const looksLikeJson = /\.json$/i.test(fileName) || trimmed.startsWith("[") || trimmed.startsWith("{");
  if (looksLikeJson) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return {
        sourceFormat: "unknown",
        sourceLabel: "Malformed JSON",
        fileName,
        itemCount: 0,
        estimatedBytes,
        samples: [],
        warnings: ["Malformed JSON: could not parse export payload. Verify the file is complete and valid JSON."],
        parsedAt,
      };
    }

    const records = extractJsonArray(parsed);
    if (records && records.length > 0) {
      const sampleObjects = records.filter(isRecord);
      if (sampleObjects.some(item => isRecord(item.mapping) && ("title" in item || "create_time" in item))) {
        return parseChatGptConversations(records, fileName, estimatedBytes, parsedAt);
      }
      if (sampleObjects.some(item => Array.isArray(item.chat_messages) && ("name" in item || "created_at" in item))) {
        return parseClaudeConversations(records, fileName, estimatedBytes, parsedAt);
      }
      if (sampleObjects.some(item => typeof item.uuid === "string" && (typeof item.text === "string" || typeof item.content === "string"))) {
        return parseClaudeMemories(records, fileName, estimatedBytes, parsedAt);
      }
    }

    return {
      sourceFormat: "unknown",
      sourceLabel: "Unrecognized JSON",
      fileName,
      itemCount: 0,
      estimatedBytes,
      samples: [],
      warnings: [
        "Unrecognized JSON structure. Expected ChatGPT conversations.json ({ title, create_time, mapping }) or Claude conversations.json / memories.json.",
      ],
      parsedAt,
    };
  }

  return parseOpenClawMarkdown(content, fileName, estimatedBytes, parsedAt);
}

export function buildNormalizedExportBundle(preview: MigrationPreview): NormalizedExportBundle {
  return {
    schemaVersion: "litecowork.migration.v1",
    privacyMode: "local-client-side-only",
    generatedAt: new Date().toISOString(),
    sourceFormat: preview.sourceFormat,
    sourceLabel: preview.sourceLabel,
    fileName: preview.fileName,
    summary: {
      itemCount: preview.itemCount,
      previewOnly: true,
      includedSamples: preview.samples.length,
      omittedItems: preview.itemCount - preview.samples.length,
      estimatedBytes: preview.estimatedBytes,
      warningCount: preview.warnings.length,
    },
    warnings: [...preview.warnings],
    items: preview.samples.map(sample => ({ ...sample })),
  };
}
