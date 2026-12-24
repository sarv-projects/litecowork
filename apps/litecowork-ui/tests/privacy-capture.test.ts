import assert from "node:assert/strict";
import test from "node:test";
import { setPrivacyCaptureProtection } from "../src/shell/privacy-capture.ts";

test("setPrivacyCaptureProtection invokes Tauri IPC with boolean enabled flag", async () => {
  const calls: Array<{ cmd: string; enabled: boolean }> = [];
  const result = await setPrivacyCaptureProtection(true, async (cmd, args) => {
    calls.push({ cmd, enabled: args.enabled });
  });
  assert.deepEqual(result, { enabled: true, applied: true });
  assert.deepEqual(calls, [{ cmd: "set_privacy_capture_protection", enabled: true }]);
});

test("setPrivacyCaptureProtection degrades cleanly when IPC is unavailable", async () => {
  const result = await setPrivacyCaptureProtection(false, async () => {
    throw new Error("Tauri runtime unavailable");
  });
  assert.deepEqual(result, { enabled: false, applied: false });
});
