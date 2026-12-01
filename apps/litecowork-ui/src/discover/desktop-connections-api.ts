import { invoke } from "@tauri-apps/api/core";
import { type OperatorBridgeResponse, operatorBridgeResponse } from "../api/operator-bridge.ts";
import {
  GITHUB_DEVICE_VERIFICATION_URI,
  parseConnectionListPage,
  parseDeviceAuthorizationPanel,
  type ConnectionListPage,
  type DeviceAuthorizationPanel,
  type KeystoreProbe,
} from "./connections-state.ts";

const MAX_CONNECTION_RESPONSE_BASE64 = 512 * 1024;

export type DeviceAuthorizationAvailability = {
  keystore: KeystoreProbe;
  appClientConfigured: boolean;
};

export type DeviceAuthorizationPollResult =
  | { kind: "PENDING"; version: number }
  | { kind: "AUTHORIZED"; connectionId: string }
  | { kind: "TERMINAL"; state: string };

export type GoldenOperationResult =
  | { kind: "ok"; status: number; body: unknown }
  | { kind: "refused"; status: number; message: string };

export type ConnectionsApi = {
  availability(signal?: AbortSignal): Promise<DeviceAuthorizationAvailability>;
  list(signal?: AbortSignal): Promise<ConnectionListPage>;
  begin(requestId: string, signal?: AbortSignal): Promise<DeviceAuthorizationPanel>;
  poll(
    authAttemptId: string,
    expectedVersion: number,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<DeviceAuthorizationPollResult>;
  cancel(
    authAttemptId: string,
    expectedVersion: number,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<void>;
  disconnect(
    connectionId: string,
    expectedVersion: number,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<void>;
  issueConnectorReadGrant(
    connectionId: string,
    conversationId: string,
    repositoryOwner: string,
    repositoryName: string,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<GoldenOperationResult>;
  goldenRead(
    connectionId: string,
    repositoryOwner: string,
    repositoryName: string,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<GoldenOperationResult>;
  goldenWrite(
    connectionId: string,
    repositoryOwner: string,
    repositoryName: string,
    issueNumber: number,
    body: string,
    requestId: string,
    signal?: AbortSignal,
  ): Promise<GoldenOperationResult>;
  openVerificationUri(): Promise<void>;
};

function decodeBridge(bridge: OperatorBridgeResponse, signal?: AbortSignal): Response {
  return operatorBridgeResponse(bridge, {
    signal,
    maxEncodedLength: MAX_CONNECTION_RESPONSE_BASE64,
  });
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function parseAvailability(value: unknown): DeviceAuthorizationAvailability {
  const root = asRecord(value);
  if (!root || typeof root.app_client_configured !== "boolean" || typeof root.keystore !== "string") {
    throw new Error("Connection availability response is invalid.");
  }
  const keystore: KeystoreProbe =
    root.keystore === "AVAILABLE" || root.keystore === "UNAVAILABLE" || root.keystore === "UNKNOWN"
      ? root.keystore
      : "UNKNOWN";
  return {
    keystore,
    appClientConfigured: root.app_client_configured,
  };
}

function parsePollResult(value: unknown): DeviceAuthorizationPollResult {
  const root = asRecord(value);
  if (!root || typeof root.state !== "string") {
    throw new Error("Device authorization poll response is invalid.");
  }
  if (root.state === "PENDING") {
    const version = typeof root.version === "number" && Number.isInteger(root.version) && root.version > 0
      ? root.version
      : null;
    if (version === null) throw new Error("Device authorization poll is missing version.");
    return { kind: "PENDING", version };
  }
  if (root.state === "AUTHORIZED" && typeof root.connection_id === "string" && root.connection_id.length > 0) {
    return { kind: "AUTHORIZED", connectionId: root.connection_id };
  }
  return { kind: "TERMINAL", state: root.state };
}

export function desktopConnectionsApi(workspaceId: string): ConnectionsApi {
  return {
    async availability(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>(
        "probe_connection_device_authorization_availability",
        { workspaceId },
      );
      const response = decodeBridge(bridge, signal);
      if (!response.ok) {
        throw new Error("Connection availability could not be read from the local Runtime.");
      }
      return parseAvailability(await response.json());
    },

    async list(signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("list_connections", {
        workspaceId,
        status: null,
      });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) {
        throw new Error("Connections could not be listed from the local Runtime.");
      }
      return parseConnectionListPage(await response.json());
    },

    async begin(requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("begin_connection", {
        workspaceId,
        requestId,
      });
      const response = decodeBridge(bridge, signal);
      if (response.status === 503) {
        throw new Error("GitHub App device authorization is not configured on this Runtime.");
      }
      if (!response.ok) {
        throw new Error("Connect GitHub could not start device authorization.");
      }
      return parseDeviceAuthorizationPanel(await response.json());
    },

    async poll(authAttemptId, expectedVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("poll_connection_device_authorization", {
        workspaceId,
        authAttemptId,
        expectedVersion,
        requestId,
      });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) {
        const body = await response.json().catch(() => null);
        const record = asRecord(body);
        if (record && typeof record.state === "string") {
          return parsePollResult(body);
        }
        throw new Error("Device authorization poll failed.");
      }
      return parsePollResult(await response.json());
    },

    async cancel(authAttemptId, expectedVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("cancel_connection_device_authorization", {
        workspaceId,
        authAttemptId,
        expectedVersion,
        requestId,
      });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) {
        throw new Error("Device authorization cancel was refused.");
      }
    },

    async disconnect(connectionId, expectedVersion, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("disconnect_connection", {
        workspaceId,
        connectionId,
        expectedVersion,
        requestId,
      });
      const response = decodeBridge(bridge, signal);
      if (!response.ok) {
        throw new Error("Disconnect was refused by the local Runtime.");
      }
    },

    async issueConnectorReadGrant(
      connectionId,
      conversationId,
      repositoryOwner,
      repositoryName,
      requestId,
      signal,
    ) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("issue_connector_read_grant", {
        workspaceId,
        connectionId,
        requestId,
        conversationId,
        repositoryOwner,
        repositoryName,
      });
      const response = decodeBridge(bridge, signal);
      const body = await response.json().catch(() => null);
      if (!response.ok) {
        return {
          kind: "refused",
          status: response.status,
          message: goldenRefusalMessage(response.status, body, "read"),
        };
      }
      return { kind: "ok", status: response.status, body };
    },

    async goldenRead(connectionId, repositoryOwner, repositoryName, requestId, signal) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("request_golden_read", {
        workspaceId,
        connectionId,
        requestId,
        repositoryOwner,
        repositoryName,
      });
      const response = decodeBridge(bridge, signal);
      const body = await response.json().catch(() => null);
      if (!response.ok) {
        return {
          kind: "refused",
          status: response.status,
          message: goldenRefusalMessage(response.status, body, "read"),
        };
      }
      return { kind: "ok", status: response.status, body };
    },

    async goldenWrite(
      connectionId,
      repositoryOwner,
      repositoryName,
      issueNumber,
      bodyText,
      requestId,
      signal,
    ) {
      if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
      const bridge = await invoke<OperatorBridgeResponse>("request_golden_write", {
        workspaceId,
        connectionId,
        requestId,
        repositoryOwner,
        repositoryName,
        issueNumber,
        body: bodyText,
      });
      const response = decodeBridge(bridge, signal);
      const body = await response.json().catch(() => null);
      if (!response.ok) {
        return {
          kind: "refused",
          status: response.status,
          message: goldenRefusalMessage(response.status, body, "write"),
        };
      }
      return { kind: "ok", status: response.status, body };
    },

    async openVerificationUri() {
      // Native command opens only the fixed allowlisted URI; WebView cannot supply another.
      await invoke("open_github_device_verification_uri", {
        verificationUri: GITHUB_DEVICE_VERIFICATION_URI,
      });
    },
  };
}

function goldenRefusalMessage(status: number, body: unknown, kind: "read" | "write"): string {
  const root = asRecord(body);
  const detail = root && typeof root.message === "string" ? root.message
    : root && typeof root.error === "string" ? root.error
      : null;
  if (status === 503) {
    return kind === "read"
      ? "Golden read is unavailable (missing grant, keystore resolve, or Invocation authority)."
      : "Golden write is unavailable (Needs You Approval, Effect admission, or broker dependency).";
  }
  if (status === 409 || status === 412) {
    return "Connection state changed. Reload Connections and retry.";
  }
  if (status === 403 || status === 401) {
    return "Golden operation was denied for this Workspace.";
  }
  return detail ?? `Golden ${kind} was refused (${status}).`;
}
