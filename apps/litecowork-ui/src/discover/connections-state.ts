// Pure Connect GitHub action state for Feature 006 (006-T13 / T03 fail-closed).
//
// Keystore unavailability and missing App client configuration never upgrade
// into an enabled Connect control. Catalog health=UNKNOWN never implies CONNECTED.

export type KeystoreProbe = "AVAILABLE" | "UNAVAILABLE" | "UNKNOWN";

export type ConnectGitHubState = "READY" | "UNAVAILABLE" | "NOT_CONFIGURED";

export type ConnectGitHubAction = {
  allowed: boolean;
  reason: string;
  state: ConnectGitHubState;
};

/**
 * Decide whether Connect GitHub may start device authorization.
 *
 * OS keystore Unavailable and missing Runtime App client ID fail closed.
 * Probe UNKNOWN is treated as unavailable (never optimistic).
 */
export function connectGitHubAction(
  keystore: KeystoreProbe,
  appClientConfigured: boolean,
): ConnectGitHubAction {
  if (keystore === "UNAVAILABLE" || keystore === "UNKNOWN") {
    return {
      allowed: false,
      reason:
        keystore === "UNAVAILABLE"
          ? "OS keystore is unavailable; Connect cannot store credentials."
          : "Keystore availability is unknown; Connect stays disabled.",
      state: "UNAVAILABLE",
    };
  }
  if (!appClientConfigured) {
    return {
      allowed: false,
      reason: "GitHub App is not configured on this Runtime.",
      state: "NOT_CONFIGURED",
    };
  }
  return {
    allowed: true,
    reason: "",
    state: "READY",
  };
}

export type ConnectionStatusView =
  | "CONNECTING"
  | "CONNECTED"
  | "DEGRADED"
  | "REAUTH_REQUIRED"
  | "REVOKED"
  | "DISCONNECTED"
  | "UNKNOWN";

/**
 * Map a Connection status string to a closed UI label. Unknown values never
 * render as CONNECTED.
 */
export function connectionStatusView(status: string | null | undefined): ConnectionStatusView {
  switch (status) {
    case "CONNECTING":
    case "CONNECTED":
    case "DEGRADED":
    case "REAUTH_REQUIRED":
    case "REVOKED":
    case "DISCONNECTED":
      return status;
    default:
      return "UNKNOWN";
  }
}

/**
 * Remote revoke copy: local disconnect never claims GitHub revoked the App.
 */
export function remoteRevocationMessage(
  remoteRevocation: string | null | undefined,
): string | null {
  if (remoteRevocation === "OWNER_ACTION_REQUIRED") {
    return "Local credentials were revoked. Revoke the GitHub App authorization in GitHub account Settings → Applications → Authorized GitHub Apps.";
  }
  if (remoteRevocation === "CONFIRMED") {
    return "Remote GitHub App authorization was confirmed revoked.";
  }
  return null;
}

/**
 * Golden read/write controls. CONNECTED alone never implies grant or Approval.
 * Revoked/disconnected Connections stay disabled.
 */
export function goldenReadAction(status: ConnectionStatusView): {
  allowed: boolean;
  reason: string;
} {
  if (status === "CONNECTED") {
    return { allowed: true, reason: "" };
  }
  return {
    allowed: false,
    reason: status === "REVOKED" || status === "DISCONNECTED"
      ? "This Connection is revoked; golden read is unavailable."
      : "Golden read requires a CONNECTED Connection and an exact connector read grant.",
  };
}

export function goldenWriteAction(status: ConnectionStatusView): {
  allowed: boolean;
  reason: string;
} {
  if (status === "CONNECTED") {
    return { allowed: true, reason: "" };
  }
  return {
    allowed: false,
    reason: status === "REVOKED" || status === "DISCONNECTED"
      ? "This Connection is revoked; golden write is unavailable."
      : "Golden write requires a CONNECTED Connection and an exact Needs You Approval.",
  };
}

/** Exact GitHub device verification destination (006 AC-014 / AC-017). */
export const GITHUB_DEVICE_VERIFICATION_URI = "https://github.com/login/device";

/**
 * Accept only the fixed GitHub device verification URI. Provider-returned
 * variants with query strings, alternate hosts, or http schemes are refused.
 */
export function allowedVerificationUri(uri: string | null | undefined): boolean {
  return uri === GITHUB_DEVICE_VERIFICATION_URI;
}

export type ConnectionListItem = {
  connectionId: string;
  workspaceId: string;
  externalProviderRef: string;
  accountRef: string | null;
  status: ConnectionStatusView;
  remoteRevocation: string;
  createdAt: string;
  updatedAt: string;
  version: number;
};

export type ConnectionListPage = {
  items: ConnectionListItem[];
  nextCursor: string | null;
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function asString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asVersion(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value > 0 ? value : null;
}

/**
 * Parse a Connection list Operator projection. Unknown statuses never become CONNECTED.
 */
export function parseConnectionListPage(value: unknown): ConnectionListPage {
  const root = asRecord(value);
  if (!root || !Array.isArray(root.items)) {
    throw new Error("Connection list response is invalid.");
  }
  const items: ConnectionListItem[] = [];
  for (const entry of root.items) {
    const row = asRecord(entry);
    if (!row) throw new Error("Connection list item is invalid.");
    const connectionId = asString(row.connection_id);
    const workspaceId = asString(row.workspace_id);
    const externalProviderRef = asString(row.external_provider_ref);
    const status = connectionStatusView(asString(row.status));
    const remoteRevocation = asString(row.remote_revocation) ?? "NOT_ATTEMPTED";
    const createdAt = asString(row.created_at);
    const updatedAt = asString(row.updated_at);
    const version = asVersion(row.version);
    if (!connectionId || !workspaceId || !externalProviderRef || !createdAt || !updatedAt || version === null) {
      throw new Error("Connection list item is missing required fields.");
    }
    const accountRef = row.account_ref === null || row.account_ref === undefined
      ? null
      : asString(row.account_ref);
    if (row.account_ref !== null && row.account_ref !== undefined && accountRef === null) {
      throw new Error("Connection account_ref is invalid.");
    }
    items.push({
      connectionId,
      workspaceId,
      externalProviderRef,
      accountRef,
      status,
      remoteRevocation,
      createdAt,
      updatedAt,
      version,
    });
  }
  const nextCursor = root.next_cursor === null || root.next_cursor === undefined
    ? null
    : asString(root.next_cursor);
  if (root.next_cursor !== null && root.next_cursor !== undefined && nextCursor === null) {
    throw new Error("Connection list next_cursor is invalid.");
  }
  return { items, nextCursor };
}

export type DeviceAuthorizationPanel = {
  authAttemptId: string;
  version: number;
  state: string;
  verificationUri: string;
  userCode: string;
  expiresAt: string;
  pollIntervalSeconds: number;
  requestedPermissions: string[];
};

/**
 * Parse a device-authorization begin/poll projection. Refuse non-allowlisted
 * verification URIs so the UI never opens an attacker-controlled destination.
 */
export function parseDeviceAuthorizationPanel(value: unknown): DeviceAuthorizationPanel {
  const root = asRecord(value);
  if (!root) throw new Error("Device authorization response is invalid.");
  const authAttemptId = asString(root.auth_attempt_id);
  const version = asVersion(root.version);
  const state = asString(root.state);
  const verificationUri = asString(root.verification_uri);
  const userCode = asString(root.user_code);
  const expiresAt = asString(root.expires_at);
  const pollIntervalSeconds = typeof root.poll_interval_seconds === "number"
    && Number.isInteger(root.poll_interval_seconds)
    && root.poll_interval_seconds > 0
    ? root.poll_interval_seconds
    : null;
  if (!authAttemptId || version === null || !state || !verificationUri || !userCode || !expiresAt || pollIntervalSeconds === null) {
    throw new Error("Device authorization response is missing required fields.");
  }
  if (!allowedVerificationUri(verificationUri)) {
    throw new Error("Device authorization returned a disallowed verification URI.");
  }
  if (userCode.includes("device_code") || userCode.length > 64) {
    throw new Error("Device authorization user code is invalid.");
  }
  const permissions = Array.isArray(root.requested_permissions)
    ? root.requested_permissions.filter((entry): entry is string => typeof entry === "string")
    : [];
  return {
    authAttemptId,
    version,
    state,
    verificationUri,
    userCode,
    expiresAt,
    pollIntervalSeconds,
    requestedPermissions: permissions,
  };
}
