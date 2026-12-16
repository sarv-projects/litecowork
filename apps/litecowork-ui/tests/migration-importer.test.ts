import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import {
  buildNormalizedExportBundle,
  parseMigrationInput,
} from "../src/settings/migration-importer.ts";

test("parses ChatGPT conversations.json exports with mapping messages and epoch timestamps", () => {
  const payload = JSON.stringify([
    {
      title: "Architecture planning",
      create_time: 1735689600,
      mapping: {
        "node-1": {
          message: {
            author: { role: "user" },
            content: { content_type: "text", parts: ["Help me design a local-first workspace."] },
          },
        },
        "node-2": {
          message: {
            author: { role: "assistant" },
            content: { content_type: "text", parts: ["Start with an immutable revision log."] },
          },
        },
      },
    },
    {
      title: "Empty mapping thread",
      create_time: 1735776000,
      mapping: {},
    },
  ]);

  const preview = parseMigrationInput(payload, "conversations.json");
  assert.equal(preview.sourceFormat, "chatgpt-conversations");
  assert.equal(preview.itemCount, 2);
  assert.ok(preview.estimatedBytes > 0);
  assert.equal(preview.samples.length, 2);
  assert.equal(preview.samples[0].title, "Architecture planning");
  assert.equal(preview.samples[0].date, "2025-01-01T00:00:00.000Z");
  assert.equal(preview.samples[0].messageCount, 2);
  assert.match(preview.samples[0].excerpt, /local-first workspace/);
  assert.equal(preview.warnings.length, 1);
  assert.match(preview.warnings[0], /no extractable text content/);

  const bundle = buildNormalizedExportBundle(preview);
  assert.equal(bundle.schemaVersion, "litecowork.migration.v1");
  assert.equal(bundle.privacyMode, "local-client-side-only");
  assert.equal(bundle.summary.itemCount, 2);
  assert.equal(bundle.items.length, 2);
});

test("parses Claude conversations.json exports", () => {
  const payload = JSON.stringify([
    {
      name: "Rust daemon review",
      created_at: "2026-04-12T10:30:00Z",
      chat_messages: [
        { sender: "human", text: "Check the socket permissions for litecoworkd." },
        { sender: "assistant", text: "Verify 0600 permissions on the local socket." },
      ],
    },
  ]);

  const preview = parseMigrationInput(payload, "claude-conversations.json");
  assert.equal(preview.sourceFormat, "claude-conversations");
  assert.equal(preview.itemCount, 1);
  assert.equal(preview.warnings.length, 0);
  assert.equal(preview.samples[0].title, "Rust daemon review");
  assert.equal(preview.samples[0].date, "2026-04-12T10:30:00.000Z");
  assert.equal(preview.samples[0].messageCount, 2);
  assert.match(preview.samples[0].excerpt, /socket permissions/);
});

test("parses Claude memories.json exports", () => {
  const payload = JSON.stringify([
    {
      uuid: "12345678-aaaa-bbbb-cccc-1234567890ab",
      text: "Prefers TypeScript strict mode and zero-network client previews.",
    },
    {
      uuid: "87654321-aaaa-bbbb-cccc-1234567890ab",
      text: "Works on LiteCowork desktop workstation.",
    },
  ]);

  const preview = parseMigrationInput(payload, "memories.json");
  assert.equal(preview.sourceFormat, "claude-memories");
  assert.equal(preview.itemCount, 2);
  assert.equal(preview.warnings.length, 0);
  assert.equal(preview.samples[0].itemKind, "memory");
  assert.match(preview.samples[0].excerpt, /TypeScript strict mode/);
});

test("parses OpenClaw SOUL.md and Markdown knowledge exports split by headings", () => {
  const markdown = [
    "# Persona & Principles",
    "Direct, grounded, local-first assistant.",
    "",
    "## Memory Log 2026-11-15",
    "User prefers pnpm and automated browser verification.",
    "",
    "## Active Projects",
    "LiteCowork UI Wave 5 upgrades.",
  ].join("\n");

  const preview = parseMigrationInput(markdown, "SOUL.md");
  assert.equal(preview.sourceFormat, "openclaw-markdown");
  assert.match(preview.sourceLabel, /OpenClaw Markdown/);
  assert.equal(preview.itemCount, 3);
  assert.equal(preview.warnings.length, 0);
  assert.equal(preview.samples[0].title, "Persona & Principles");
  assert.equal(preview.samples[1].title, "Memory Log 2026-11-15");
  assert.equal(preview.samples[1].date, "2026-11-15T00:00:00.000Z");
  assert.equal(preview.samples[2].itemKind, "knowledge-section");

  const headingless = parseMigrationInput("Plain notes without headings.", "notes.txt");
  assert.equal(headingless.sourceFormat, "openclaw-markdown");
  assert.equal(headingless.itemCount, 1);
  assert.equal(headingless.warnings.length, 1);
  assert.match(headingless.warnings[0], /No Markdown headings/);
});

test("handles malformed JSON, unrecognized JSON, and empty input safely without throwing", () => {
  const malformed = parseMigrationInput("{ not valid json", "conversations.json");
  assert.equal(malformed.sourceFormat, "unknown");
  assert.equal(malformed.itemCount, 0);
  assert.match(malformed.warnings[0], /Malformed JSON/);

  const unrecognized = parseMigrationInput(JSON.stringify({ hello: "world" }), "unknown.json");
  assert.equal(unrecognized.sourceFormat, "unknown");
  assert.equal(unrecognized.itemCount, 0);
  assert.match(unrecognized.warnings[0], /Unrecognized JSON/);

  const empty = parseMigrationInput("   \n  ", "MEMORY.md");
  assert.equal(empty.sourceFormat, "unknown");
  assert.equal(empty.itemCount, 0);
  assert.match(empty.warnings[0], /empty/i);
});

test("migration importer modules perform zero network or Tauri invoke calls", async () => {
  const parserSource = await readFile(new URL("../src/settings/migration-importer.ts", import.meta.url), "utf8");
  const panelSource = await readFile(new URL("../src/settings/MigrationImporterPanel.tsx", import.meta.url), "utf8");
  for (const source of [parserSource, panelSource]) {
    assert.doesNotMatch(source, /\bfetch\s*\(|XMLHttpRequest|WebSocket|\binvoke\s*\(/);
  }
});


test("large exports report exactly which preview data was included", () => {
  const data = Array.from({ length: 10000 }, (_, index) => ({
    title: "Thread " + index, mapping: { m: { message: { content: { parts: ["long text ".repeat(30)] } } } },
  }));
  const preview = parseMigrationInput(JSON.stringify(data), "conversations.json");
  const bundle = buildNormalizedExportBundle(preview);
  assert.equal(bundle.summary.itemCount, 10000);
  assert.equal(bundle.summary.includedSamples, 25);
  assert.equal(bundle.summary.omittedItems, 9975);
  assert.equal(bundle.summary.previewOnly, true);
  assert.equal(bundle.items.length, 25);
  assert.equal(buildNormalizedExportBundle(parseMigrationInput(JSON.stringify(data.slice(0, 1)),
    "one.json")).summary.previewOnly, true);
});
