import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { getWorkbenchStartOptions } from "../src/workbench/workbench-object-registry.ts";

const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const panel = await readFile(join(packageRoot, "src/workbench/WorkbenchPanel.tsx"), "utf8");
const objectRegistry = await readFile(join(packageRoot, "src/workbench/workbench-object-registry.ts"), "utf8");
const workbenchLayout = await readFile(join(packageRoot, "src/workbench/workbench-layout.ts"), "utf8");
const app = (
  await Promise.all([
    readFile(join(packageRoot, "src/App.tsx"), "utf8"),
    readFile(join(packageRoot, "src/shell/upload-resume-helpers.ts"), "utf8"),
    readFile(join(packageRoot, "src/shell/AppWorkbenchAndOverlays.tsx"), "utf8"),
  ])
).join("\n");
const conversations = (
  await Promise.all([
    readFile(join(packageRoot, "src/conversations/ConversationsPage.tsx"), "utf8"),
    readFile(join(packageRoot, "src/conversations/ConversationStreamView.tsx"), "utf8"),
    readFile(join(packageRoot, "src/conversations/ConversationComposerCard.tsx"), "utf8"),
  ])
).join("\n");
const workbenchCss = await readFile(join(packageRoot, "src/workbench/workbench-panel.css"), "utf8");
const has = (source, expression) => expression.test(source);

test("side workspace is a real split beside the conversation and remains usable on narrow screens", () => {
  assert.ok(has(app, /className=\{`workspace-shell/), "the main area should contain a split-workspace shell");
  assert.ok(has(workbenchCss, /\.workspace-shell\s*\{[\s\S]*?display:\s*flex/), "conversation and pane should lay out side by side");
  assert.ok(has(workbenchCss, /min-width:\s*min\(420px, 80vw\)/), "the pane should have a useful desktop width");
  assert.ok(has(workbenchCss, /max-width:\s*min\(1600px, calc\(100% - 426px\)\)/), "the pane cap should reserve both 420 px columns and the divider");
  assert.ok(has(workbenchCss, /\.workbench-panel\.is-drawer\s*\{/), "narrow screens should use a full-height drawer");
  assert.ok(has(app, /querySelector<HTMLElement>\("\.workspace-shell"\)\?\.clientWidth/), "layout should measure the actual split container rather than assume a navigation width");
  assert.ok(has(app, /workbenchContainerWidth < WORKBENCH_MIN_WIDTH \+ WORKBENCH_CONVERSATION_MIN_WIDTH \+ WORKBENCH_RESIZER_WIDTH/), "drawer mode should begin only when two readable columns no longer fit");
  assert.ok(has(app, /contentRight - e\.clientX/), "pointer resizing should measure the content area's actual right edge");
  assert.ok(has(workbenchCss, /\.workbench-panel\.modern-workbench\[hidden\]/), "hidden pane must leave the conversation layout");
});

test("the open-object strip has accessible tabs, per-object close controls and a unified plus chooser", () => {
  assert.ok(has(panel, /workbench-object-tabs/), "open objects should appear in the pane header");
  assert.ok(has(panel, /role="tablist"/), "the strip should expose tab semantics");
  assert.ok(has(panel, /role="tab"/), "each object tab should be keyboard accessible");
  assert.ok(has(panel, /aria-label=\{`Close \$\{tab\.label\}`\}/), "each object needs an independent close button");
  assert.ok(has(panel, /aria-label="Open a file, URL, or app"/), "the + chooser should be named for its file, URL and app actions");
  assert.ok(has(panel, /placeholder="Open a file, URL, or app…"/), "the + chooser should unify file, URL and app search");
  assert.ok(has(panel, /handleTabListKeyDown/), "the tab strip should support arrow/Home/End navigation");
  assert.ok(has(panel, /workbench-start-view/), "New tab should have a useful workspace start state");
  assert.ok(has(panel, /aria-label="New apps"/), "the right-side New tab should label its launch destinations");
  assert.ok(has(panel, /data-workbench-tab-id=\{tab\.tabId\}/), "New tab participates in the same tab strip as open objects");
  assert.ok(has(panel, /workbench-start-grid/), "the core workspace surfaces should be distinct from secondary tools");
  assert.ok(has(panel, /getWorkbenchStartOptions\(\)/), "the landing grid must follow the canonical reference action order");
  assert.ok(has(objectRegistry, /getWorkbenchStartOptions[\s\S]*?startGroup === "APPS"/), "the complete four-action core group remains visible regardless of current readiness");
  assert.ok(has(panel, /disabled=\{!option\.openable\}/), "unavailable cards remain non-dispatchable until their owner path exists");
  assert.ok(has(panel, /workbench-start-action-status/), "the card clearly exposes readiness instead of hiding the capability");
  assert.ok(has(panel, /More views \(/), "secondary capabilities remain discoverable in the + chooser with their blocker text");
});

test("opening a file creates a separate exact Resource revision tab and never shows stale content", () => {
  assert.ok(has(panel, /createWorkbenchResourceTab\(workspaceId, resource\)/), "opening a file should use the central object registry helper with current Workspace scope");
  assert.ok(has(objectRegistry, /kind:\s*"RESOURCE"/), "resource tabs must be distinct from generic tool views");
  assert.ok(has(objectRegistry, /resource:\$\{encodeURIComponent\(workspaceId\)\}:\$\{encodeURIComponent\(resource\.resourceId\)\}:\$\{encodeURIComponent\(resource\.resourceRevisionId\)\}/), "tab identity must include Workspace, Resource and revision IDs");
  assert.ok(has(app, /key=\{selectedWorkspaceId\}/), "workspace changes remount the panel and clear stale object tabs");
  assert.ok(has(app, /workspaceId=\{selectedWorkspaceId \?\? ""\}/), "object reads are bound to the selected Workspace");
  assert.ok(has(panel, /onClick=\{\(\) => openResource\(resource\)\}/), "opening a resource should create its object tab");
  assert.ok(has(panel, /previewResourceId === activeResource\.resourceId/), "content must match the opened Resource ID");
  assert.ok(has(panel, /previewResourceRevisionId === activeResource\.resourceRevisionId/), "content must match the exact opened revision");
  assert.ok(has(panel, /Opening this exact Resource revision/), "loading should be visible while the owner read is pending");
  assert.ok(has(panel, /preview\.length === 0/), "empty files must be distinct from loading files");
  assert.ok(has(panel, /These are imported Workspace Resources, not a live filesystem browser/), "the view must state its actual boundary");
});

test("unserved surfaces stay visibly unavailable and cannot open fake tabs", () => {
  for (const view of ["Files", "Changes", "Browser", "Computer", "Terminal", "Activity", "Canvas", "Side chat", "Subagents"]) {
    assert.ok(panel.includes(view) || objectRegistry.includes(view), `chooser should explain ${view} through its UI-only registry entry`);
  }
  assert.ok(has(panel, /moreChooserOptions\.map/), "secondary and unserved views must remain discoverable in the chooser disclosure");
  assert.ok(has(panel, /disabled=\{!option\.surfaceOpenable\}[\s\S]{0,160}aria-describedby=/), "unserved views must be non-openable and have an explanation");
  assert.ok(has(panel, /createWorkbenchViewTab\(view\)/), "view creation must be guarded by the central registry");
  assert.ok(has(objectRegistry, /Manual page preview only/), "the URL preview must be distinguished from managed Browser");
  assert.ok(has(objectRegistry, /requires a real Environment-bound PTY/), "Terminal readiness must name its missing owner path");
  assert.ok(has(objectRegistry, /Opens the idle Desktop setup only[\s\S]*Screen selection is unavailable[\s\S]*separate consent[\s\S]*never starts capture/), "Computer setup and capture authority must remain distinct");
  assert.ok(has(panel, /View your computer screen[\s\S]*Choose screen[\s\S]*Screen sharing is unavailable in this build/), "the right pane exposes an honest idle screen-sharing setup surface");
  const computerBranch = panel.match(/activeView === "computer" \? \([\s\S]*?\) : activeView === "canvas"/)?.[0] ?? "";
  assert.ok(computerBranch.includes("<ComputerStatusNotice />"), "the Desktop tab keeps its single-purpose setup card");
  assert.doesNotMatch(computerBranch, /<UnavailableNotice/, "the Desktop setup must not repeat its unavailability in a second card");
  assert.ok(has(panel, /disabled[\s\S]*>\s*Choose screen/), "screen selection stays disabled until its native owner path is served");
  assert.ok(!has(panel, /aria-label="Take over computer"/), "no unbacked takeover action may appear");
});

test("the contextual side panel accompanies selected work and respects explicit choice", () => {
  const visibility = app.match(/const workbenchDesktopVisible = getWorkbenchDesktopVisibility\([\s\S]*?\);/)?.[0] ?? "";
  assert.ok(has(visibility, /workbenchLayoutByWorkspace\[workbenchLayoutKey\]/), "visibility should use the saved Workspace preference");
  assert.ok(has(app, /hasCompanionWorkbenchContext\(\{[\s\S]*?page,[\s\S]*?selectedConversationId,[\s\S]*?selectedWorkspaceId,[\s\S]*?openedTask,[\s\S]*?hasActiveWorkbenchObject:\s*workbenchHasActiveTab/), "the shell should include only a selected Conversation, same-Workspace Task detail, or active object as companion context");
  assert.ok(has(visibility, /hasCompanionContext/), "visibility should use the derived companion-workspace context");
  assert.ok(has(app, /onActiveTabChange=\{setWorkbenchHasActiveTab\}/), "the shell should receive the selected view state from the pane");
  assert.ok(has(panel, /onActiveTabChange\(activeTab\?\.kind === "VIEW" \|\| activeTab\?\.kind === "RESOURCE"\)/), "only a concrete view or Resource tab should keep the contextual pane open; New tab is not an active object");
  assert.ok(has(app, /if \(previousWorkspaceId !== workspaceId\) \{[\s\S]*?setSelectedConversationId\(null\)/), "Workspace changes must clear the previous Conversation selection before deriving visibility");
  assert.ok(has(app, /getWorkbenchDefaultWidth\(getWorkbenchContainerWidth\(\)\)/), "initial width and reset should use the measured split-container width");
  assert.ok(has(app, /getWorkbenchResizeTarget\(event\.key,[^\n]+workbenchContainerWidth/), "the divider should support keyboard resizing against the measured split container");
  assert.ok(has(app, /aria-label="Resize Conversation and side workspace"/), "the divider should be named for assistive technology");
  assert.ok(has(workbenchCss, /\.workbench-resizer:focus-visible/), "the keyboard resize target needs visible focus");
  assert.ok(has(app, /new ResizeObserver\(updateWidth\)/), "content changes such as navigation width should update the layout bounds");
  assert.ok(has(panel, /aria-label="Close side panel"/), "the drawer close button should have a screen-reader label");
  assert.ok(has(app, /querySelectorAll<HTMLElement>\([\s\S]*?summary[\s\S]*?\)/), "drawer focus management should include the chooser and other native controls");
  assert.ok(has(app, /getClientRects\(\)\.length > 0/), "drawer focus management should skip hidden controls");
  assert.ok(has(app, /<span>Side panel<\/span>/), "the app chrome should use plain language");
  assert.ok(!has(app, /<span>Workbench<\/span>/), "the internal feature name should not be shown in the control");
});

test("New tab keeps the four common actions while Desktop setup stays a separate contextual surface", () => {
  assert.deepEqual(getWorkbenchStartOptions().map(option => option.id), ["terminal", "diffs", "sideChat", "files"]);
  assert.deepEqual(getWorkbenchStartOptions().map(option => option.label), ["Terminal", "Changes", "Side chat", "Files"]);
  assert.deepEqual(getWorkbenchStartOptions().map(option => option.openable), [false, false, false, true]);
  assert.match(panel, /workbench-start-section-heading[^\n]*[\s\S]*?<span>New<\/span>/,
    "the New tab's action group is named New, as in the supplied reference");
  assert.match(panel, /className="workbench-start-search"/,
    "the New tab has its own file/URL opener as shown in the supplied workspace reference");
  assert.match(panel, /placeholder="Search files or enter a URL"/,
    "the New-tab opener remains separate from the broader plus catalog");
  assert.match(panel, /placeholder="Open a file, URL, or app…"/,
    "the plus chooser owns the unified file, URL and app search");
  assert.match(panel, /aria-label="Open a file, URL, or app"/,
    "the plus control is named for its actual file, URL and app actions");
  assert.match(workbenchCss, /\.workbench-start-grid\s*\{[^}]*grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\)/,
    "the four New actions render as the reference's horizontal card row on a wide pane");
  assert.match(workbenchCss, /\.workbench-start-view\s*\{[^}]*display:\s*flex/,
    "the New card group can be centered within the available right pane");
  assert.match(workbenchCss, /\.workbench-start-content\s*\{[^}]*margin:\s*auto/,
    "the card group is centered in both axes when there is free pane space");
  assert.match(workbenchCss, /\.workbench-start-action\s*\{[^}]*min-height:\s*142px/,
    "each action has a roomy, tappable card surface rather than a navigation row");
  assert.match(workbenchCss, /@container workbench-start\s*\(max-width:\s*639px\)[\s\S]*?grid-template-columns:\s*repeat\(2,\s*minmax\(0,\s*1fr\)\)/,
    "the four cards reflow into two columns when the pane cannot fit the reference row");
  assert.match(workbenchCss, /@container workbench-start\s*\(max-width:\s*319px\)[\s\S]*?grid-template-columns:\s*minmax\(0,\s*1fr\)/,
    "very narrow drawers keep cards usable in one column");
  assert.match(panel, /startAppOptions\.map/);
  assert.match(panel, /aria-label="New apps"/);
  assert.match(panel, /workbench-start-action-status/,
    "unavailable paths remain disabled and visibly marked without inventing provider readiness");
  assert.ok(!has(objectRegistry, /id: "computer",[\s\S]{0,220}startGroup:/), "Desktop setup does not become a generic New action");
  const computerEntry = objectRegistry.match(/\{\s*id: "computer",[\s\S]*?\n  \},/)?.[0] ?? "";
  assert.match(computerEntry, /surfaceOpenable: true/,
    "the safe setup surface stays openable");
  assert.match(computerEntry, /openable: false/,
    "the screen-capture action remains unavailable");
});

test("ordinary active Conversation activity stays central while the companion workspace remains available", () => {
  const visibility = app.match(/const workbenchDesktopVisible = getWorkbenchDesktopVisibility\([\s\S]*?\);/)?.[0] ?? "";
  assert.ok(has(conversations, /activityEntries/), "the Conversation owner retains its bounded activity projection");
  assert.ok(has(conversations, /<TurnActivityView entries=\{activityEntries\}/), "reported activity remains in the central Conversation transcript");
  assert.ok(has(conversations, /aria-label=\{activeStatus === \"CANCEL_REQUESTED\" \? \"Stopping the response\" : stopping \? \"Stop responding\"/), "ordinary run control remains with the Conversation composer");
  assert.doesNotMatch(app, /ConversationRunActivity|conversationRunActivity/, "App does not relay every ordinary run into the side workspace");
  assert.doesNotMatch(panel, /CONVERSATION_ACTIVITY|createConversationRunActivityTab|workbench-run-activity/, "the side workspace does not auto-open a duplicate run log");
  assert.ok(has(visibility, /getWorkbenchDesktopVisibility\(\s*workbenchLayoutByWorkspace\[workbenchLayoutKey\],\s*hasCompanionContext,?\s*\)/), "wide visibility follows the explicit Workspace preference or selected work/object context");
  assert.ok(has(workbenchLayout, /context\.page === "Conversations" && Boolean\(context\.selectedConversationId\)/), "an existing Conversation is a companion-workspace context");
  assert.ok(has(workbenchLayout, /context\.page === "Work"[\s\S]*?context\.openedTask\?\.workspaceId === context\.selectedWorkspaceId/), "only a Task detail owned by the current Workspace is a companion-workspace context");
  assert.ok(has(panel, /activeView === \"computer\"/), "real Computer sessions remain a distinct owner-backed contextual surface");
});
