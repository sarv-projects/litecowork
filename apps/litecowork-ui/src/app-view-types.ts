import type { PinnedResourceRefView } from "./tasks/task-view-types";
import type { ResourceUploadContextDocument } from "./resources/resource-upload-resume.ts";
import type { ResourceSourceMatch } from "./resources/source-span-highlights";

export type ConversationNavigationIntent =
  | { kind: "NEW_CHAT" }
  | { kind: "OPEN_CONVERSATION"; conversationId: string }
  | { kind: "OPEN_WORKSPACE"; workspaceId: string };

export type RuntimeStatus = {
  state: string;
  runtimeId: string | null;
  localIncarnationId: string | null;
  blockers: string[];
  lastShutdownClean: boolean | null;
  processRunning: boolean;
  operatorReady: boolean;
  daemonAvailable: boolean;
  detail: string | null;
};

export type RuntimeLifecycleView = {
  runtimeId: string;
  startupPolicy: "MANUAL" | "LOGIN_BACKGROUND" | "ALWAYS_ON_SERVICE";
  incarnation: {
    runtimeIncarnationId: string;
    runtimeId: string;
    processStartedAt: string;
    litecoworkVersion: string;
    recoveredFromUncleanShutdown: boolean;
    recoveryState: "STARTING" | "RECOVERING" | "READY" | "DEGRADED" | "DRAINING" | "STOPPING" | "STOPPED";
    readyAt: string | null;
    stoppedAt: string | null;
    version: number;
  };
  availability: "PAIRING" | "STARTING" | "RECOVERING" | "ONLINE" | "DEGRADED" | "DRAINING" | "OFFLINE" | "REVOKED";
  blockers: Array<{
    blockerId: string;
    code: "DEPENDENCY_UNAVAILABLE" | "RUNTIME_UNAVAILABLE";
    safeMessage: string;
    resolutionHint: string;
    createdAt: string;
  }>;
};

export type WorkspaceView = {
  workspaceId: string;
  name: string;
  replicationPolicy: string;
  defaultAgentBindingId: string | null;
  primaryCoworkerId?: string | null;
  status: string;
  version: number;
};

export type AgentInstallationView = {
  agentId: string;
  displayName: string;
  protocolCandidate: string;
  installation: string;
  version: string | null;
  authentication: string;
  sessionReadiness: string;
};

export type AgentProfileObservationView = {
  endpointId: string;
  runtimeId: string;
  runtimeIncarnationId: string;
  compatible: boolean;
  readiness: string;
  observedAt: string;
  offerExpiresAt: string;
  constraints?: Record<string, unknown>;
};

export type AgentEndpointView = {
  endpointId: string;
  agentProfileId: string;
  protocol: string;
  topology: string;
  protocolVersion: string | null;
  capabilities: Record<string, unknown>;
};

export type AgentProfileView = {
  agentProfileId: string;
  providerKey: string;
  displayName: string;
  endpoints: AgentEndpointView[];
  discoveredAt: string;
  observations: AgentProfileObservationView[];
};

export type AgentProfilePageView = { items: AgentProfileView[]; nextCursor: string | null };

export type AgentBindingView = {
  agentBindingId: string;
  workspaceId: string;
  agentProfileId: string;
  runtimeId: string | null;
  endpointSelectionPolicy: Record<string, unknown>;
  authRef: Record<string, unknown> | null;
  configuration: Record<string, unknown>;
  enabled: boolean;
  leadEligible: boolean;
  createdAt: string;
  version: number;
};

export type AgentBindingPageView = { items: AgentBindingView[]; nextCursor: string | null };

export type RuntimeWorkspaceBindingView = {
  runtimeWorkspaceBindingId: string;
  runtimeId: string;
  workspaceId: string;
  enrollmentMode: "LOCAL_ENROLLMENT" | "MESH_PAIRING";
  status: "PENDING" | "ACTIVE" | "REVOKED";
  roles: string[];
  createdAt: string;
  activatedAt: string | null;
  revokedAt: string | null;
  version: number;
};

export type ResourceView = {
  resourceId: string;
  workspaceId: string;
  resourceRevisionId: string;
  displayName: string;
  mediaType: string;
  contentDigest: string;
  sizeBytes: number;
};

export type ResourceTextIndexRebuildView = {
  requestId: string;
  correlationId: string;
  workspaceId: string;
  resourceId: string;
  resourceRevisionId: string;
  contentDigest: string;
  outcome: "INDEXED" | "NOT_INDEXABLE";
  reason: "UNSUPPORTED_TYPE" | "OVER_SIZE_LIMIT" | "INVALID_UTF8" | "CONTROL_CHARACTERS" | "TERM_LIMIT_EXCEEDED" | null;
};

export type WorkspaceRootView = {
  workspaceId: string;
  workspaceRootId: string;
  resourceId: string;
  displayName: string;
  watchPolicy: string;
  replicationPolicy: string;
  status: "ACTIVE" | "PAUSED" | "REVOKED" | "UNAVAILABLE";
  locationAvailability: "AVAILABLE" | "OFFLINE" | "PLACEHOLDER" | "REVOKED" | "UNKNOWN" | "UNAVAILABLE";
  version: number;
};

export type WorkspaceRootPageView = { items: WorkspaceRootView[]; nextCursor: string | null };
export type WorkspaceRootScanFeedback = {
  kind: "loading" | "result" | "error" | "stale" | "unsupported" | "rejected";
  message: string;
  rootVersion: number;
};
export type TaskInputSelection = PinnedResourceRefView & { displayName: string };
export type ResourcePageView = { items: ResourceView[]; nextCursor: string | null };
export type ResourceSearchResultView = {
  resourceId: string;
  resourceRevisionId: string;
  sourceContentDigest: string;
  sourceMatches: ResourceSourceMatch[];
  displayName: string;
  freshness: string;
  matchReasons: string[];
  snippet: string | null;
};
export type ResourceSearchPreviewView = { text: string; resourceRevisionId: string; contentDigest: string };
export type PreviewSearchPin = { contentDigest: string; matches: ResourceSourceMatch[] };
export type ResourceContentScanView = {
  candidatesScanned: number;
  textResourcesChecked: number;
  skippedUnsupportedType: number;
  skippedOverFileLimit: number;
  skippedRevisionChanged: number;
  byteBudgetExhausted: boolean;
  candidateBudgetExhausted: boolean;
  maxCandidates: number;
  maxFileBytes: number;
  maxTotalBytes: number;
};
export type ResourceSearchPageView = {
  items: ResourceSearchResultView[];
  nextCursor: string | null;
  mode: string;
  contentScan: ResourceContentScanView | null;
};
export type UploadRangeView = { startOffset: number; endOffsetInclusive: number; sha256: string };
export type ResourceUploadView = {
  uploadId: string;
  workspaceId: string;
  displayName: string;
  mediaType: string;
  expectedSizeBytes: number;
  expectedDigest: string | null;
  contextDocument: ContextDocumentCreateMetadata | null;
  folderRelativePath: string | null;
  committedResourceId: string | null;
  chunkSizeBytes: number;
  receivedRanges: UploadRangeView[];
  nextMissingOffset: number;
  state: string;
  expiresAt: string;
};
export type ContextDocumentCreateMetadata = ResourceUploadContextDocument;
export type LocalUploadResume = {
  workspaceId: string;
  fileKey: string;
  displayName: string;
  folderRelativePath: string | null;
  mediaType: string;
  sizeBytes: number;
  lastModified: number;
  createRequestId: string;
  uploadId?: string;
  commitRequestId?: string;
  chunkRequestIds?: Record<string, string>;
};
export type ResourceUploadResumeForget = {
  workspaceId: string;
  resumeKey: string;
  uploadId: string;
  displayName: string;
  terminalState: "FAILED" | "EXPIRED";
};
export type PendingTaskSave = {
  workspaceId: string;
  objective: string;
  leadAgentBindingId: string;
  coworkerId: string | null;
  expectedCoworkerVersion: number | null;
  inputRefs: PinnedResourceRefView[];
  requestId: string;
};

export type WorkspaceInstructionView = {
  workspaceId: string;
  revision: number;
  parentRevisions: number[];
  contentRef: { workspace_id?: string; resource_id?: string; revision_id?: string | null };
  contentDigest: string;
  authoredBy: Record<string, unknown>;
  createdAt: string;
};
