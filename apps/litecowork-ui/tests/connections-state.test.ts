import assert from "node:assert/strict";
import test from "node:test";

import {
  allowedVerificationUri,
  connectGitHubAction,
  connectionStatusView,
  GITHUB_DEVICE_VERIFICATION_URI,
  goldenReadAction,
  goldenWriteAction,
  parseConnectionListPage,
  parseDeviceAuthorizationPanel,
  remoteRevocationMessage,
} from "../src/discover/connections-state.ts";

test("connectGitHubAction fails closed when keystore is unavailable or unknown", () => {
  assert.deepEqual(connectGitHubAction("UNAVAILABLE", true), {
    allowed: false,
    reason: "OS keystore is unavailable; Connect cannot store credentials.",
    state: "UNAVAILABLE",
  });
  assert.deepEqual(connectGitHubAction("UNKNOWN", true), {
    allowed: false,
    reason: "Keystore availability is unknown; Connect stays disabled.",
    state: "UNAVAILABLE",
  });
});

test("connectGitHubAction fails closed when GitHub App client is not configured", () => {
  assert.deepEqual(connectGitHubAction("AVAILABLE", false), {
    allowed: false,
    reason: "GitHub App is not configured on this Runtime.",
    state: "NOT_CONFIGURED",
  });
});

test("connectGitHubAction allows Connect only when keystore and App client are ready", () => {
  assert.deepEqual(connectGitHubAction("AVAILABLE", true), {
    allowed: true,
    reason: "",
    state: "READY",
  });
});

test("connectionStatusView never upgrades unknown catalog health into CONNECTED", () => {
  assert.equal(connectionStatusView("CONNECTED"), "CONNECTED");
  assert.equal(connectionStatusView("REVOKED"), "REVOKED");
  assert.equal(connectionStatusView("UNKNOWN"), "UNKNOWN");
  assert.equal(connectionStatusView(null), "UNKNOWN");
  assert.equal(connectionStatusView("healthy"), "UNKNOWN");
});

test("golden read/write stay disabled unless Connection is CONNECTED", () => {
  assert.equal(goldenReadAction("CONNECTED").allowed, true);
  assert.equal(goldenWriteAction("CONNECTED").allowed, true);
  assert.equal(goldenReadAction("REVOKED").allowed, false);
  assert.equal(goldenWriteAction("DISCONNECTED").allowed, false);
  assert.match(goldenReadAction("DEGRADED").reason, /CONNECTED/);
});

test("remoteRevocationMessage keeps OWNER_ACTION_REQUIRED distinct from confirmed remote revoke", () => {
  assert.match(
    remoteRevocationMessage("OWNER_ACTION_REQUIRED") ?? "",
    /Authorized GitHub Apps/,
  );
  assert.match(remoteRevocationMessage("CONFIRMED") ?? "", /confirmed revoked/);
  assert.equal(remoteRevocationMessage("NOT_ATTEMPTED"), null);
});

test("allowedVerificationUri accepts only the fixed GitHub device URI", () => {
  assert.equal(allowedVerificationUri(GITHUB_DEVICE_VERIFICATION_URI), true);
  assert.equal(allowedVerificationUri("https://github.com/login/device?x=1"), false);
  assert.equal(allowedVerificationUri("https://evil.example/device"), false);
});

test("parseConnectionListPage never upgrades unknown status into CONNECTED", () => {
  const page = parseConnectionListPage({
    items: [{
      connection_id: "connection-1",
      workspace_id: "workspace-1",
      external_provider_ref: "github.app",
      account_ref: "octocat",
      status: "healthy",
      remote_revocation: "NOT_ATTEMPTED",
      created_at: "2026-11-29T00:00:00Z",
      updated_at: "2026-11-29T00:00:00Z",
      version: 1,
    }],
    next_cursor: null,
  });
  assert.equal(page.items[0]?.status, "UNKNOWN");
});

test("parseDeviceAuthorizationPanel refuses a non-allowlisted verification URI", () => {
  assert.throws(
    () => parseDeviceAuthorizationPanel({
      auth_attempt_id: "auth_attempt_1",
      version: 1,
      state: "PENDING",
      verification_uri: "https://evil.example/device",
      user_code: "ABCD-EFGH",
      expires_at: "2026-11-29T00:15:00Z",
      poll_interval_seconds: 5,
      requested_permissions: ["issues:write"],
    }),
    /disallowed verification URI/,
  );
  const panel = parseDeviceAuthorizationPanel({
    auth_attempt_id: "auth_attempt_1",
    version: 1,
    state: "PENDING",
    verification_uri: GITHUB_DEVICE_VERIFICATION_URI,
    user_code: "ABCD-EFGH",
    expires_at: "2026-11-29T00:15:00Z",
    poll_interval_seconds: 5,
    requested_permissions: ["issues:write"],
  });
  assert.equal(panel.verificationUri, GITHUB_DEVICE_VERIFICATION_URI);
  assert.equal(panel.userCode, "ABCD-EFGH");
});
