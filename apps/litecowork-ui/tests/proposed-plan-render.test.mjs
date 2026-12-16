import assert from "node:assert/strict";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import react from "@vitejs/plugin-react";
import { createServer } from "vite";

const vite = await createServer({
  configFile: false,
  root: fileURLToPath(new URL("..", import.meta.url)),
  plugins: [react()],
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
  appType: "custom",
});
const { ProposedPlanReview } = await vite.ssrLoadModule("/src/tasks/ProposedPlanReview.tsx");
after(async () => vite.close());

test("review displays producer, revision and ordered dependencies as inert text", () => {
  const proposal = { agentSessionId: "planner-id", taskSpecRevision: 4, steps: [
    { title: "Collect", objective: "<script>hello</script>", logicalKey: "one", requiredCapabilities: [{semantic_requirement: "Read files", operation_ids: ["read"]}], acceptanceCriteria: [] },
    { title: "Compare", objective: "Report differences", dependencies: ["one"], requiredCapabilities: [], acceptanceCriteria: [{mandatory:true, required_evidence:"VERIFIED", description:"Check totals"}] },
  ] };
  const html = renderToStaticMarkup(createElement(ProposedPlanReview, { proposal }));
  assert.match(html, /planner-id/);
  assert.match(html, /Read files.*VERIFIED.*Check totals/s);
  assert.match(html, /Task specification 4/);
  assert.match(html, /Collect.*Compare.*Report differences.*Depends on:.*one/s);
  assert.match(html, /&lt;script&gt;/);
  assert.doesNotMatch(html, /<script|<button/);
});
