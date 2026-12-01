import assert from "node:assert/strict";
import { after, test } from "node:test";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { transformWithEsbuild } from "vite";

const projectRoot = fileURLToPath(new URL("..", import.meta.url));
const tempDir = await mkdtemp(join(projectRoot, ".tmp-needs-you-workspace-"));
after(async () => rm(tempDir, { recursive: true, force: true }));

// This is a static markup contract test. Remove only the stylesheet import so it can render
// the actual component without Vite SSR's CSS fetch path; production build owns CSS coverage.
const componentPath = join(projectRoot, "src/needs-you/NeedsYouWorkspace.tsx");
const componentSource = await readFile(componentPath, "utf8");
assert.ok(componentSource.includes('import "./needs-you-workspace.css";'));
const { code } = await transformWithEsbuild(
  componentSource.replace('import "./needs-you-workspace.css";', ""),
  "NeedsYouWorkspace.tsx",
  { loader: "tsx", jsx: "automatic" },
);
const compiledPath = join(tempDir, "NeedsYouWorkspace.mjs");
await writeFile(compiledPath, code);
const { NeedsYouWorkspace, nextNeedsYouWorkspaceTab } = await import(pathToFileURL(compiledPath).href);

test("Needs You tabs expose independent labelled panels and one selected keyboard stop", () => {
  const html = renderToStaticMarkup(createElement(NeedsYouWorkspace, {
    activeTab: "DELIVERY",
    onTabChange: () => {},
    decisions: createElement("p", null, "Decision owner view"),
    delivery: createElement("p", null, "Delivery owner view"),
  }));

  assert.match(html, /role="tablist" aria-label="Needs You views"/);
  assert.match(html, /id="needs-you-decisions-tab"[^>]*aria-selected="false"[^>]*aria-controls="needs-you-decisions-panel"[^>]*tabindex="-1"/);
  assert.match(html, /id="needs-you-delivery-tab"[^>]*aria-selected="true"[^>]*aria-controls="needs-you-delivery-panel"[^>]*tabindex="0"/);
  assert.match(html, /id="needs-you-decisions-panel"[^>]*aria-labelledby="needs-you-decisions-tab"[^>]*hidden=""/);
  assert.match(html, /id="needs-you-delivery-panel"[^>]*aria-labelledby="needs-you-delivery-tab"[^>]*>.*Delivery owner view/s);
});

test("Needs You tab keys wrap and Home/End select the first or last view", () => {
  assert.equal(nextNeedsYouWorkspaceTab("DECISIONS", "ArrowRight"), "DELIVERY");
  assert.equal(nextNeedsYouWorkspaceTab("DELIVERY", "ArrowRight"), "DECISIONS");
  assert.equal(nextNeedsYouWorkspaceTab("DELIVERY", "ArrowLeft"), "DECISIONS");
  assert.equal(nextNeedsYouWorkspaceTab("DECISIONS", "ArrowLeft"), "DELIVERY");
  assert.equal(nextNeedsYouWorkspaceTab("DELIVERY", "Home"), "DECISIONS");
  assert.equal(nextNeedsYouWorkspaceTab("DECISIONS", "End"), "DELIVERY");
  assert.equal(nextNeedsYouWorkspaceTab("DECISIONS", "Enter"), null);
});
