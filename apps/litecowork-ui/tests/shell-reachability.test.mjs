import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const app = await readFile(new URL("../src/App.tsx", import.meta.url), "utf8");
const appSidebar = await readFile(new URL("../src/shell/AppSidebar.tsx", import.meta.url), "utf8");
const runtimeActions = await readFile(new URL("../src/shell/useRuntimeAndAgentActions.ts", import.meta.url), "utf8");
const recentItemOpener = await readFile(new URL("../src/shell/useRecentItemOpener.ts", import.meta.url), "utf8");
const registry = await readFile(new URL("../src/shell/navigation-registry.ts", import.meta.url), "utf8");
const directory = await readFile(new URL("../src/shell/NavigationDirectory.tsx", import.meta.url), "utf8");
const conversationPage = await readFile(new URL("../src/conversations/ConversationsPage.tsx", import.meta.url), "utf8");
const conversationHeader = await readFile(new URL("../src/conversations/ConversationHeaderAndBanners.tsx", import.meta.url), "utf8");
const conversationStyles = await readFile(new URL("../src/conversations/conversations-page.css", import.meta.url), "utf8");
const globalStyles = await readFile(new URL("../src/styles.css", import.meta.url), "utf8");
const shellSource = `${app}\n${appSidebar}\n${runtimeActions}\n${recentItemOpener}`;
const conversationSource = `${conversationPage}\n${conversationHeader}`;

function pageUnion() {
  const match = registry.match(/export type Page =([\s\S]*?);/);
  assert.ok(match, "Page union present");
  return [...match[1].matchAll(/"([^"]+)"/g)].map(item => item[1]);
}

function navigationLabels() {
  const block = registry.match(/export const NAVIGATION_ROUTES[\s\S]*?\n\];/);
  assert.ok(block, "navigation route catalog present");
  return [...block[0].matchAll(/page: "([^"]+)"/g)].map(item => item[1]);
}

test("every mounted Page has a navigation path (AC-021)", () => {
  const labels = new Set(navigationLabels());
  for (const page of pageUnion()) {
    assert.ok(labels.has(page), `${page} is in the Page union but has no navigation entry`);
  }
});

test("navigation has no label outside the Page union", () => {
  const pages = new Set(pageUnion());
  for (const label of navigationLabels()) assert.ok(pages.has(label), `${label} is not a Page`);
});

test("Back and Forward are removed because navigation never pushes history (AC-021)", () => {
  assert.doesNotMatch(app, /window\.history\.(back|forward)\(/);
  assert.doesNotMatch(app, /aria-label="(Back|Forward)"/);
  assert.doesNotMatch(app, /history\.pushState|history\.replaceState/);
});

function sidebarSource() {
  const start = appSidebar.indexOf('id="main-navigation"');
  const end = appSidebar.indexOf("</aside>", start);
  assert.ok(start > 0 && end > start, "sidebar block present");
  return appSidebar.slice(start, end);
}

test("every Page is reachable from the rendered sidebar or a documented in-page link (AC-021)", () => {
  const placements = [...registry.matchAll(/page: "([^"]+)", label: "[^"]+", placement: "([^"]+)"/g)];
  const direct = new Set(placements.map(([, page]) => page));
  assert.match(directory, /MORE_HUBS\.map\(hub => renderHub\(hub\.id\)\)/);
  assert.match(directory, /TRANSITIONAL_MORE_PAGES\.map/);
  assert.match(directory, /onAgentSettings/);
  const inPage = new Set(["Routines"]);
  assert.match(app, /requestPageNavigation\("Routines"\)/);
  for (const page of pageUnion()) {
    assert.ok(direct.has(page) || inPage.has(page), `${page} is not reachable from the sidebar`);
  }
});

test("primary shell keeps workspace entry points compact and secondary domains in More (A-123)", () => {
  const sidebar = sidebarSource();
  assert.match(sidebar, /New Chat/);
  assert.match(sidebar, /Recents/);
  assert.match(sidebar, /requestPageNavigation\("Projects", navigationGuardFocusTarget\(\)\)/);
  assert.match(sidebar, /requestPageNavigation\("Needs You", navigationGuardFocusTarget\(\)\)/);
  assert.match(sidebar, /requestPageNavigation\("Settings", navigationGuardFocusTarget\(\)\)/);
  for (const page of ["Work", "Coworkers", "Library", "Automations", "Discover", "Dashboard", "Goals", "Ideas"]) {
    assert.match(registry, new RegExp(`page: "${page}"`), `${page} remains reachable from the catalog`);
  }
  assert.match(registry, /page: "Notifications", label: "Delivery & updates", placement: "INTERNAL_ALIAS"/);
  assert.match(registry, /TRANSITIONAL_MORE_PAGES: readonly Page\[\] = \["Work"\]/);
  assert.match(app, /page === "Needs You" \|\| page === "Notifications"/);
  assert.match(app, /onOpenNotifications=\{\(\) => requestPageNavigation\("Notifications"\)\}/);
  assert.match(directory, /aria-label="New Task"/);
  assert.match(shellSource, /requestPageNavigation\("Home", navigationGuardFocusTarget\(\)\)/);
  assert.doesNotMatch(sidebar, /sidebar-section-count/);
});

test("Projects is a Workspace-backed destination and does not invent a Project API (A-123)", () => {
  assert.match(app, /page === "Projects"/);
  assert.match(app, /<WorkspaceProjectsPage\b/);
  assert.match(shellSource, /list_workspaces/);
  assert.doesNotMatch(shellSource, /create_project|list_projects|ProjectStore/);
});

test("New Chat creates an explicit blank-chat intent and preserves the Library navigation guard", () => {
  const sidebar = sidebarSource();
  assert.match(sidebar, /requestConversationNavigation\(\{ kind: "NEW_CHAT" \}/);
  assert.match(app, /pendingConversationNavigationIntent/);
  assert.match(shellSource, /pendingLibraryNavigation === null/);
  assert.match(conversationPage, /shouldAutoSelectFirstConversation\(currentExternalSelectedId, suppressAutoSelectFirstConversation\.current\)/);
});

test("narrow Conversation has a menu trigger wired to the shared drawer and focus-return ref", () => {
  assert.match(conversationSource, /className="icon-button mobile-navigation-toggle conversation-navigation-toggle"/);
  assert.match(conversationSource, /aria-controls="main-navigation"/);
  assert.match(conversationSource, /aria-haspopup="dialog"/);
  assert.match(conversationSource, /aria-expanded=\{navigationOpen\}/);
  assert.match(conversationSource, /ref=\{navigationTriggerRef\}/);
  assert.match(conversationSource, /onClick=\{onOpenNavigation\}/);
  assert.match(app, /onOpenNavigation=\{\(\) => \{ setWorkbenchOpen\(false\); setNavigationOpen\(true\); \}\}/);
  assert.match(app, /navigationTriggerRef=\{navigationTriggerRef\}/);
  assert.match(globalStyles, /mobile-navigation-toggle:not\(\.conversation-navigation-toggle\)/);
  assert.match(conversationStyles, /\.conversation-top-breadcrumbs \.conversation-navigation-toggle\s*\{\s*display: none;\s*\}/);
  assert.match(conversationStyles, /@media \(max-width: 900px\)[\s\S]*?\.conversation-top-breadcrumbs \.conversation-navigation-toggle\s*\{[\s\S]*?display: inline-flex/);
  assert.match(app, /if \(window\.innerWidth <= 900\) navigationTriggerRef\.current\?\.focus\(\)/);
});

test("More is a keyboard disclosure that keeps the active secondary destination labeled", () => {
  assert.match(directory, /<details className="sidebar-more" open=\{props\.open\} onToggle=\{event => props\.onOpenChange\(event\.currentTarget\.open\)\}>/);
  assert.match(directory, /More\{props\.page === "Work"/);
  assert.match(directory, /aria-current=\{props\.page === page \? "page" : undefined\}/);
  assert.match(registry, /export function togglePinnedHub/);
});

test("App.tsx has no duplicated Operator-unavailable page bodies; one shared panel is used (011-T20)", () => {
  assert.doesNotMatch(app, /<h2>Local Operator unavailable<\/h2>/);
  assert.ok((app.match(/<OperatorUnavailablePanel\b/g) ?? []).length >= 6);
});

test("LibraryPage lives in its own module and App imports it", () => {
  assert.doesNotMatch(app, /\nfunction LibraryPage\(/);
  assert.match(app, /(?:import \{ LibraryPage \} from "\.\/library\/LibraryPage"|lazy\(\(\) => import\("\.\/library\/LibraryPage"\))/);
});
