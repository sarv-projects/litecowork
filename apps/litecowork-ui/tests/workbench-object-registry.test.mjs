import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import {
  WORKBENCH_OBJECT_REGISTRY,
  createWorkbenchResourceTab,
  createWorkbenchStartTab,
  createWorkbenchViewTab,
  chooseWorkbenchCloseFallback,
  matchesWorkbenchObjectSearch,
  getWorkbenchStartOptions,
  getWorkbenchChooserOptions,
} from "../src/workbench/workbench-object-registry.ts";

const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const panel = await readFile(join(packageRoot, "src/workbench/WorkbenchPanel.tsx"), "utf8");

test("one UI-only registry defines each view identity, label, readiness and openability", () => {
  const ids = WORKBENCH_OBJECT_REGISTRY.map(option => option.id);
  assert.equal(new Set(ids).size, ids.length, "view IDs are unique");
  assert.deepEqual(ids, ["terminal", "diffs", "sideChat", "files", "computer", "subagents", "browser", "activity", "canvas"]);
  assert.deepEqual(
    WORKBENCH_OBJECT_REGISTRY.filter(option => option.openable).map(option => option.id),
    ["files", "browser"],
  );
  assert.deepEqual(
    WORKBENCH_OBJECT_REGISTRY.filter(option => option.surfaceOpenable).map(option => option.id),
    ["files", "computer", "browser", "activity"],
    "surface availability is separate from provider/action readiness",
  );
  for (const option of WORKBENCH_OBJECT_REGISTRY) {
    assert.ok(option.label.length > 0);
    assert.ok(option.description.length > 0);
    assert.equal(option.group, option.readiness === "Available" || option.readiness === "Preview only" ? "available" : "unavailable");
  }
});

test("the New tab matches the core work actions without treating Desktop as a launch action", () => {
  const apps = getWorkbenchStartOptions();
  assert.deepEqual(apps.map(option => option.id), ["terminal", "diffs", "sideChat", "files"]);
  assert.deepEqual(apps.map(option => option.label), ["Terminal", "Changes", "Side chat", "Files"]);
  assert.deepEqual(apps.map(option => option.openable), [false, false, false, true]);
  assert.ok(apps.every(option => option.startGroup === "APPS"));
  const desktop = WORKBENCH_OBJECT_REGISTRY.find(option => option.id === "computer");
  assert.match(desktop.description, /idle Desktop setup.*Screen selection is unavailable.*separate consent.*never starts capture/i,
    "Desktop must disclose its explicit source-selection and local-view consent requirements");
  assert.equal(desktop.startGroup, undefined,
    "Desktop is a contextual session view, not a generic New-tab launch action");
  assert.equal(desktop.openable, false, "the missing capture provider does not become available because its surface exists");
  assert.equal(desktop.surfaceOpenable, true, "the safe idle Computer setup surface remains reachable");
  assert.equal(desktop.readiness, "Setup only");
  assert.equal(desktop.chooserGroup, "PRIMARY",
    "Computer setup is directly discoverable in the + chooser even while its provider action is unavailable");
  assert.equal(WORKBENCH_OBJECT_REGISTRY.find(option => option.id === "sideChat")?.startOrder, 2,
    "Side chat remains a core New-tab action as in the supplied workspace reference");
  assert.equal(WORKBENCH_OBJECT_REGISTRY.find(option => option.id === "browser")?.startGroup, undefined,
    "manual URL preview belongs to the address field, not a fake app tile");
});

test("New tab keeps the common actions separate from the full + chooser", () => {
  const primary = getWorkbenchStartOptions();

  assert.deepEqual(primary.map(option => option.id), ["terminal", "diffs", "sideChat", "files"],
    "New tab should keep Terminal, Changes, Side chat and Files in stable reference order regardless of readiness");
  assert.deepEqual(primary.map(option => option.openable), [false, false, false, true],
    "only surfaces backed by a current owner path are actionable");
  assert.match(panel, /placeholder="Search files or enter a URL"/);
  assert.match(panel, /disabled=\{!option\.openable\}/,
    "unserved cards remain visibly disabled rather than starting a fake surface");
  assert.doesNotMatch(panel, /More tools/,
    "the New tab should not duplicate the top-right + view chooser with a second secondary catalog");

  const unavailableIds = WORKBENCH_OBJECT_REGISTRY.filter(option => !option.openable).map(option => option.id);
  assert.deepEqual(unavailableIds, ["terminal", "diffs", "sideChat", "computer", "subagents", "activity", "canvas"],
    "unavailable capabilities remain represented in the canonical registry");
  assert.ok(getWorkbenchChooserOptions("PRIMARY").some(option => option.id === "computer"),
    "Desktop remains discoverable in the full chooser as a contextual Computer session view");
  assert.ok(panel.includes("moreChooserOptions.map"),
    "the + chooser must continue to expose secondary capabilities and their exact blockers");
  assert.ok(panel.includes('aria-label="New apps"'),
    "the New tab labels its core app cards accessibly");
});

test("the + chooser surfaces reference quick actions in order and leaves secondary views searchable", () => {
  const primary = getWorkbenchChooserOptions("PRIMARY");
  const more = getWorkbenchChooserOptions("MORE");

  assert.deepEqual(primary.map(option => option.id), ["files", "terminal", "diffs", "canvas", "sideChat", "computer"]);
  assert.deepEqual(primary.map(option => option.label), ["Files", "Terminal", "Changes", "Canvas", "Side chat", "Desktop"]);
  assert.deepEqual(primary.map(option => option.openable), [true, false, false, false, false, false]);
  assert.deepEqual(more.map(option => option.id), ["activity", "browser", "subagents"]);
  assert.ok(panel.includes("primaryChooserOptions.map"), "the common actions are visible immediately below the unified search");
  assert.ok(panel.includes("More views ("), "secondary views remain available through a compact disclosure");
  assert.ok(panel.indexOf("primaryChooserOptions.map") < panel.indexOf("More views (")
    && panel.indexOf("More views (") < panel.indexOf('aria-label="Open New tab"'),
  "New tab stays after the reference quick actions and secondary catalog");
  assert.match(panel, /workbench-view-option-description sr-only/,
    "quick-action blockers remain available to assistive technology without expanding every row");
  assert.match(panel, /title=\{!option\.surfaceOpenable \? option\.description : undefined\}/,
    "pointer users can inspect the blocker for a disabled quick action");
  assert.match(panel, /!hasStartTab[\s\S]*?aria-label="Open New tab"/,
    "New tab is offered only after it is closed, rather than taking the first slot in the default chooser");
  assert.match(panel, /canSearchWorkspaceFiles[\s\S]*?Search Workspace files for/,
    "unmatched plain text offers a visible Files-filter action");
});

test("Desktop opens a safe idle setup surface without enabling capture", () => {
  const desktop = WORKBENCH_OBJECT_REGISTRY.find(option => option.id === "computer");
  assert.ok(desktop);
  assert.equal(desktop.startGroup, undefined);
  assert.equal(desktop.openable, false);
  assert.equal(desktop.surfaceOpenable, true);
  assert.deepEqual(createWorkbenchViewTab("computer"), {
    tabId: "view:computer",
    kind: "VIEW",
    view: "computer",
    label: "Desktop",
  }, "the plus chooser can open an idle setup surface without starting capture");
  assert.equal(matchesWorkbenchObjectSearch(desktop, "computer"), true);
  assert.equal(matchesWorkbenchObjectSearch(desktop, "desktop"), true);
  assert.equal(matchesWorkbenchObjectSearch(desktop, "unrelated"), false);
  assert.match(desktop.description, /never starts capture/i);
  assert.match(panel, /Choose screen/);
  assert.match(panel, /Choose screen[\s\S]*?disabled/,
    "screen selection stays disabled until its native provider and owner route are served");
  assert.match(panel, /No screen is being captured/);
});

test("view tabs receive stable IDs and registry labels", () => {
  assert.deepEqual(createWorkbenchViewTab("files"), {
    tabId: "view:files",
    kind: "VIEW",
    view: "files",
    label: "Files",
  });
  assert.deepEqual(createWorkbenchViewTab("browser"), {
    tabId: "view:browser",
    kind: "VIEW",
    view: "browser",
    label: "Browser preview",
  });
  assert.deepEqual(createWorkbenchViewTab("computer")?.tabId, "view:computer",
    "the safe Computer setup surface may open without making capture available");
});

test("New tab has a stable start identity for the right-workspace tab strip", () => {
  assert.deepEqual(createWorkbenchStartTab(), {
    tabId: "new-tab",
    kind: "START",
    label: "New tab",
  });
});

test("resource tabs use the exact resource and revision identity", () => {
  const tab = createWorkbenchResourceTab("workspace/alpha", {
    resourceId: "resource/a",
    resourceRevisionId: "rev:7",
    displayName: "report.md",
    mediaType: "text/markdown",
  });
  assert.equal(tab.tabId, "resource:workspace%2Falpha:resource%2Fa:rev%3A7");
  assert.equal(tab.kind, "RESOURCE");
  assert.equal(tab.workspaceId, "workspace/alpha");
  assert.equal(tab.resource.resourceId, "resource/a");
  assert.equal(tab.resource.resourceRevisionId, "rev:7");
  assert.equal(tab.label, "report.md");
});

test("closing an active tab chooses the nearest left tab, then first, then Start", () => {
  const tabs = ["a", "b", "c", "d"].map(tabId => ({ tabId }));
  const start = createWorkbenchStartTab();
  assert.deepEqual(chooseWorkbenchCloseFallback(tabs, "c", "c"), { tabId: "b" });
  assert.deepEqual(chooseWorkbenchCloseFallback(tabs, "a", "a"), { tabId: "b" });
  assert.deepEqual(chooseWorkbenchCloseFallback(tabs, "d", "b"), { tabId: "b" });
  assert.equal(chooseWorkbenchCloseFallback(tabs, "a", "a"), tabs[1]);
  assert.equal(chooseWorkbenchCloseFallback([tabs[0]], "a", "a"), null);
  assert.deepEqual(chooseWorkbenchCloseFallback([tabs[0], start], "a", "a"), start,
    "closing the last object selects the still-open New tab");
  assert.deepEqual(chooseWorkbenchCloseFallback([tabs[0], start], "new-tab", "new-tab"), tabs[0],
    "closing New tab selects the nearest remaining object");
});

test("the panel renders quick views first and keeps secondary views in a searchable disclosure", () => {
  assert.match(panel, /WORKBENCH_OBJECT_REGISTRY/);
  assert.match(panel, /primaryChooserOptions\.map/);
  assert.match(panel, /More views \(/);
  assert.match(panel, /open=\{Boolean\(viewQuery\.trim\(\)\) \|\| showUnavailableViews\}/);
  assert.match(panel, /chooseWorkbenchCloseFallback/);
  assert.doesNotMatch(panel, /WORKBENCH_VIEW_OPTIONS|WORKBENCH_TAB_LABELS/);
});

test("New tab is a closeable workspace tab and the separate plus chooser can reopen it", () => {
  assert.match(panel, /createWorkbenchStartTab\(\)/);
  assert.match(panel, /workbench-new-tab-group/);
  assert.match(panel, /canClose = !isStartTab \|\| openTabs\.length > 1/,
    "New tab has a close control only while another object tab remains");
  assert.match(panel, /aria-label="Open New tab"/,
    "the plus chooser can reopen New tab after it is closed");
  assert.match(panel, /const tabIds = openTabs\.map\(tab => tab\.tabId\)/,
    "keyboard navigation follows the actual open tabs");
});

test("the object registry is presentation metadata and has no provider or authorization dependency", async () => {
  const registry = await readFile(join(packageRoot, "src/workbench/workbench-object-registry.ts"), "utf8");
  assert.doesNotMatch(registry, /^\s*import\s/m, "registry must not own provider or service dependencies");
  assert.doesNotMatch(registry, /invoke\(|listen\(|fetch\(|spawn\(/i, "registry must not perform work or dispatch commands");
});
