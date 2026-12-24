import assert from "node:assert/strict";
import test from "node:test";
import {
  WORKSPACE_ACCENT_PALETTE,
  classifyUnifiedDiff,
  shouldBlockBackgroundFocusSteal,
  workspaceAccentColor,
} from "../src/workbench/semantic-diff.ts";

test("classifyUnifiedDiff separates import, comment, config, deletion, and logic edits", () => {
  const importDiff = "@@ -1,1 +1,2 @@\n+import { foo } from './foo';\n";
  assert.equal(classifyUnifiedDiff("src/a.ts", importDiff).category, "import_only");

  const commentDiff = "@@ -1,1 +1,2 @@\n+// clarify invariant\n+   \n";
  assert.equal(classifyUnifiedDiff("src/a.ts", commentDiff).category, "comment_or_whitespace");

  const configDiff = '@@ -1,1 +1,1 @@\n-  "version": "1.0.0"\n+  "version": "1.0.1"\n';
  assert.equal(classifyUnifiedDiff("package.json", configDiff).category, "config_or_schema");

  const deletionDiff = "@@ -1,2 +0,0 @@\n-const dead = 1;\n-export { dead };\n";
  const delSummary = classifyUnifiedDiff("src/dead.ts", deletionDiff);
  assert.equal(delSummary.category, "deletion");
  assert.equal(delSummary.removedLines, 2);

  const logicDiff = "@@ -1,1 +1,1 @@\n-return a + b;\n+return a * b;\n";
  assert.equal(classifyUnifiedDiff("src/math.ts", logicDiff).category, "logic_change");
});

test("workspaceAccentColor deterministically maps workspaces into 10-color palette", () => {
  assert.equal(WORKSPACE_ACCENT_PALETTE.length, 10);
  const c1 = workspaceAccentColor("ws-alpha");
  const c2 = workspaceAccentColor("ws-alpha");
  assert.equal(c1, c2);
  assert.ok((WORKSPACE_ACCENT_PALETTE as readonly string[]).includes(c1));
});

test("shouldBlockBackgroundFocusSteal protects modals and text inputs", () => {
  assert.equal(
    shouldBlockBackgroundFocusSteal({
      hasOpenModal: true,
      activeElementTag: "BODY",
      activeElementIsContentEditable: false,
    }),
    true,
  );
  assert.equal(
    shouldBlockBackgroundFocusSteal({
      hasOpenModal: false,
      activeElementTag: "TEXTAREA",
      activeElementIsContentEditable: false,
    }),
    true,
  );
  assert.equal(
    shouldBlockBackgroundFocusSteal({
      hasOpenModal: false,
      activeElementTag: "DIV",
      activeElementIsContentEditable: false,
    }),
    false,
  );
});
