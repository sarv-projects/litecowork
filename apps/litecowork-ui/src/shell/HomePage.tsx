import { useEffect, useState } from "react";
import type { RuntimeStatus, TaskInputSelection, WorkspaceView } from "../App";
import { HomeCoworkerOnboarding } from "../coworkers/HomeCoworkerOnboarding";
import type { Coworker, WorkspacePrimaryReceipt } from "../coworkers/coworker-api";
import type { desktopCoworkerApi } from "../coworkers/desktop-coworker-api";
import { canOfferLocalRuntimeStart } from "../runtime/runtime-start-readiness";
import { TaskListPanel } from "../tasks/WorkPage";
import type { HomeCoworkerSelection } from "../tasks/task-view-types";
import { WorkspaceFirstRun, type WorkspaceListState } from "../workspaces/WorkspaceFirstRun";
import type { PendingWorkspaceCreate } from "../workspaces/workspace-onboarding.ts";
import type { Page } from "./navigation-registry";

export function HomePage({
  draft,
  onDraftChange,
  runtime,
  runtimeError,
  runtimeBusy,
  startRuntime,
  refreshRuntime,
  workspace,
  workspaceListState,
  workspaceError,
  refreshWorkspaces,
  workspaceName,
  onWorkspaceNameChange,
  workspaceCreateBusy,
  pendingWorkspaceRequest,
  createWorkspace,
  workspacesCount,
  coworkerApi,
  coworkerSelection,
  onCoworkerSelectionChange,
  taskInputs,
  onRemoveTaskInput,
  onOpenLibrary,
  operatorReady,
  taskSaving,
  taskSaveError,
  hasPendingTaskSave,
  pendingTaskRetryMatches,
  onOpenPendingTask,
  onClearPendingTaskAfterReview,
  onSaveTask,
  onSettings,
  onOpenCoworkers,
  onWorkspaceUpdated,
  onOpenWork,
  onOpenTask,
}: {
  draft: string;
  onDraftChange: (value: string) => void;
  runtime: RuntimeStatus | null;
  runtimeError: string | null;
  runtimeBusy: boolean;
  startRuntime: () => Promise<void>;
  refreshRuntime: () => Promise<void>;
  workspace: WorkspaceView | null;
  workspaceListState: WorkspaceListState;
  workspaceError: string | null;
  refreshWorkspaces: () => Promise<boolean>;
  workspaceName: string;
  onWorkspaceNameChange: (name: string) => void;
  workspaceCreateBusy: boolean;
  pendingWorkspaceRequest: PendingWorkspaceCreate | null;
  createWorkspace: () => Promise<void>;
  workspacesCount: number;
  coworkerApi: ReturnType<typeof desktopCoworkerApi>;
  coworkerSelection: HomeCoworkerSelection | null;
  onCoworkerSelectionChange: (selection: HomeCoworkerSelection) => void;
  taskInputs: TaskInputSelection[];
  onRemoveTaskInput: (resourceId: string) => void;
  onOpenLibrary: () => void;
  operatorReady: boolean;
  taskSaving: boolean;
  taskSaveError: string | null;
  hasPendingTaskSave: boolean;
  pendingTaskRetryMatches: boolean;
  onOpenPendingTask: () => void;
  onClearPendingTaskAfterReview: () => void;
  onSaveTask: (selection: HomeCoworkerSelection) => Promise<void>;
  onSettings: () => void;
  onOpenCoworkers: () => void;
  onWorkspaceUpdated: (updated: WorkspacePrimaryReceipt) => void;
  onOpenWork: () => void;
  onOpenTask: (taskId: string) => void;
}) {
  const primaryCoworkerId = workspace?.primaryCoworkerId ?? null;
  const workspaceId = workspace?.workspaceId ?? "";
  const primaryCoworkerKey =
    workspace && primaryCoworkerId ? `${workspace.workspaceId}:${primaryCoworkerId}` : null;
  const [coworkerRoster, setCoworkerRoster] = useState<{
    key: string;
    status: "LOADING" | "READY" | "UNAVAILABLE";
    items: Coworker[];
    nextCursor: string | null;
    error?: string;
  } | null>(null);
  const [rosterMoreBusy, setRosterMoreBusy] = useState(false);
  const [primaryResolution, setPrimaryResolution] = useState<{
    key: string;
    status: "LOADING" | "UNAVAILABLE";
  } | null>(null);
  const [selectionFreshness, setSelectionFreshness] = useState<{
    key: string;
    status: "CHECKING" | "CURRENT" | "STALE" | "UNAVAILABLE";
  } | null>(null);
  const [refreshSelectionBusy, setRefreshSelectionBusy] = useState(false);
  const [selectionActionMessage, setSelectionActionMessage] = useState<string | null>(null);

  useEffect(() => {
    if (!workspaceId) return;
    const key = workspaceId;
    setCoworkerRoster({ key, status: "LOADING", items: [], nextCursor: null });
    if (!operatorReady) {
      setCoworkerRoster({
        key,
        status: "UNAVAILABLE",
        items: [],
        nextCursor: null,
        error: "Coworkers are unavailable while the local Runtime is offline.",
      });
      return;
    }
    const controller = new AbortController();
    void coworkerApi
      .list(undefined, controller.signal)
      .then((page) => {
        if (controller.signal.aborted) return;
        if (page.items.some((item) => item.workspace_id !== workspaceId)) {
          throw new Error("Coworker list scope mismatch.");
        }
        setCoworkerRoster({ key, status: "READY", items: page.items, nextCursor: page.next_cursor });
      })
      .catch(() => {
        if (!controller.signal.aborted) {
          setCoworkerRoster({
            key,
            status: "UNAVAILABLE",
            items: [],
            nextCursor: null,
            error: "Coworkers could not be loaded. Your draft is preserved.",
          });
        }
      });
    return () => controller.abort();
  }, [coworkerApi, operatorReady, workspaceId]);

  useEffect(() => {
    if (!workspace) return;
    if (coworkerSelection?.workspaceId === workspace.workspaceId && coworkerSelection.source === "USER") {
      return;
    }
    if (
      coworkerSelection?.workspaceId === workspace.workspaceId &&
      coworkerSelection.source === "PRIMARY" &&
      coworkerSelection.coworkerId === primaryCoworkerId
    ) {
      return;
    }
    if (!primaryCoworkerId) {
      onCoworkerSelectionChange({
        workspaceId: workspace.workspaceId,
        coworkerId: null,
        expectedVersion: null,
        name: "Workspace defaults",
        status: "WORKSPACE_DEFAULTS",
        source: "DEFAULTS",
      });
      setPrimaryResolution(null);
      return;
    }
    const key = `${workspace.workspaceId}:${primaryCoworkerId}`;
    setPrimaryResolution({ key, status: "LOADING" });
    if (!operatorReady) {
      setPrimaryResolution({ key, status: "UNAVAILABLE" });
      return;
    }
    const controller = new AbortController();
    void coworkerApi
      .get(primaryCoworkerId, controller.signal)
      .then((coworker) => {
        if (controller.signal.aborted) return;
        if (
          coworker.workspace_id !== workspace.workspaceId ||
          coworker.coworker_id !== primaryCoworkerId
        ) {
          throw new Error("Coworker response scope mismatch.");
        }
        onCoworkerSelectionChange({
          workspaceId: workspace.workspaceId,
          coworkerId: coworker.coworker_id,
          expectedVersion: coworker.version,
          name: coworker.revision.name,
          status: coworker.status,
          source: "PRIMARY",
        });
        setPrimaryResolution(null);
      })
      .catch(() => {
        if (!controller.signal.aborted) setPrimaryResolution({ key, status: "UNAVAILABLE" });
      });
    return () => controller.abort();
  }, [
    coworkerApi,
    coworkerSelection?.coworkerId,
    coworkerSelection?.source,
    coworkerSelection?.workspaceId,
    onCoworkerSelectionChange,
    operatorReady,
    primaryCoworkerId,
    workspace,
  ]);

  const currentSelection = coworkerSelection?.workspaceId === workspaceId ? coworkerSelection : null;
  const selectionKey =
    currentSelection?.coworkerId && currentSelection.expectedVersion !== null
      ? `${workspaceId}:${currentSelection.coworkerId}:${currentSelection.expectedVersion}`
      : null;

  useEffect(() => {
    if (!currentSelection || !selectionKey) {
      setSelectionFreshness(
        currentSelection ? { key: `${workspaceId}:defaults`, status: "CURRENT" } : null,
      );
      return;
    }
    if (!operatorReady) {
      setSelectionFreshness({ key: selectionKey, status: "UNAVAILABLE" });
      return;
    }
    const controller = new AbortController();
    setSelectionFreshness({ key: selectionKey, status: "CHECKING" });
    void coworkerApi
      .get(currentSelection.coworkerId!, controller.signal)
      .then((latest) => {
        if (controller.signal.aborted) return;
        if (
          latest.workspace_id !== workspaceId ||
          latest.coworker_id !== currentSelection.coworkerId
        ) {
          throw new Error("Coworker response scope mismatch.");
        }
        const status =
          latest.version === currentSelection.expectedVersion &&
          latest.status === currentSelection.status
            ? "CURRENT"
            : "STALE";
        setSelectionFreshness({ key: selectionKey, status });
      })
      .catch(() => {
        if (!controller.signal.aborted) {
          setSelectionFreshness({ key: selectionKey, status: "UNAVAILABLE" });
        }
      });
    return () => controller.abort();
  }, [
    coworkerApi,
    currentSelection?.coworkerId,
    currentSelection?.expectedVersion,
    currentSelection?.status,
    currentSelection?.workspaceId,
    operatorReady,
    selectionKey,
    workspaceId,
  ]);

  const activeCoworkers =
    coworkerRoster?.key === workspaceId
      ? coworkerRoster.items.filter((item) => item.status === "ACTIVE")
      : [];
  const selectionCheck =
    selectionKey && selectionFreshness?.key === selectionKey
      ? selectionFreshness.status
      : currentSelection?.coworkerId
        ? "CHECKING"
        : currentSelection
          ? "CURRENT"
          : "UNAVAILABLE";
  const primarySelectionSettled = !primaryCoworkerId
    ? currentSelection?.source === "USER" || currentSelection?.source === "DEFAULTS"
    : currentSelection?.source === "USER" ||
      (currentSelection?.source === "PRIMARY" &&
        currentSelection.coworkerId === primaryCoworkerId);
  const primaryResolutionUnavailable = Boolean(
    primaryCoworkerId &&
      primaryResolution?.key === primaryCoworkerKey &&
      primaryResolution.status === "UNAVAILABLE",
  );
  const selectionReady =
    Boolean(currentSelection && primarySelectionSettled && !primaryResolutionUnavailable) &&
    (currentSelection?.coworkerId === null ||
      (currentSelection?.status === "ACTIVE" && selectionCheck === "CURRENT"));

  const loadMoreCoworkers = async () => {
    const roster = coworkerRoster;
    if (
      !workspaceId ||
      roster?.key !== workspaceId ||
      !roster.nextCursor ||
      rosterMoreBusy ||
      !operatorReady
    ) {
      return;
    }
    setRosterMoreBusy(true);
    try {
      const page = await coworkerApi.list(roster.nextCursor);
      if (page.items.some((item) => item.workspace_id !== workspaceId)) {
        throw new Error("Coworker list scope mismatch.");
      }
      setCoworkerRoster((current) =>
        current?.key === workspaceId
          ? {
              ...current,
              items: [
                ...current.items,
                ...page.items.filter(
                  (item) => !current.items.some((existing) => existing.coworker_id === item.coworker_id),
                ),
              ],
              nextCursor: page.next_cursor,
            }
          : current,
      );
    } catch {
      setCoworkerRoster((current) =>
        current?.key === workspaceId
          ? { ...current, error: "More Coworkers could not be loaded. Existing selection is unchanged." }
          : current,
      );
    } finally {
      setRosterMoreBusy(false);
    }
  };

  const chooseCoworker = (coworkerId: string) => {
    if (!workspace || taskSaving) return;
    if (coworkerId === "") {
      setSelectionActionMessage(null);
      onCoworkerSelectionChange({
        workspaceId: workspace.workspaceId,
        coworkerId: null,
        expectedVersion: null,
        name: "Workspace defaults",
        status: "WORKSPACE_DEFAULTS",
        source: "USER",
      });
      return;
    }
    const selected = activeCoworkers.find((item) => item.coworker_id === coworkerId);
    if (!selected) return;
    setSelectionActionMessage(null);
    onCoworkerSelectionChange({
      workspaceId: workspace.workspaceId,
      coworkerId: selected.coworker_id,
      expectedVersion: selected.version,
      name: selected.revision.name,
      status: selected.status,
      source: "USER",
    });
  };

  const refreshCoworkerSelection = async () => {
    if (!currentSelection?.coworkerId || !workspace || !operatorReady || refreshSelectionBusy) return;
    setRefreshSelectionBusy(true);
    try {
      const latest = await coworkerApi.get(currentSelection.coworkerId);
      if (
        latest.workspace_id !== workspace.workspaceId ||
        latest.coworker_id !== currentSelection.coworkerId
      ) {
        throw new Error("Coworker response scope mismatch.");
      }
      onCoworkerSelectionChange({
        ...currentSelection,
        expectedVersion: latest.version,
        name: latest.revision.name,
        status: latest.status,
      });
      setSelectionActionMessage(
        latest.status === "ACTIVE"
          ? "Latest Coworker settings loaded. Review the selection before saving."
          : `This Coworker is ${latest.status.toLowerCase()}; choose an active Coworker to continue.`,
      );
    } catch {
      setSelectionActionMessage(
        "The selected Coworker is unavailable in this Workspace. Your draft is preserved.",
      );
    } finally {
      setRefreshSelectionBusy(false);
    }
  };

  const recipientSelection = currentSelection && primarySelectionSettled ? currentSelection : null;
  const recipientLabel =
    recipientSelection?.name ??
    (primaryCoworkerId
      ? primaryResolution?.key === primaryCoworkerKey && primaryResolution.status === "UNAVAILABLE"
        ? "Coworker unavailable"
        : "Loading Coworker…"
      : "Loading Workspace defaults…");
  const showCoworkerSelector =
    activeCoworkers.length > 1 ||
    (coworkerRoster?.key === workspaceId && coworkerRoster.nextCursor !== null) ||
    Boolean(
      recipientSelection?.coworkerId &&
        (recipientSelection.status !== "ACTIVE" ||
          selectionCheck === "STALE" ||
          selectionCheck === "UNAVAILABLE"),
    ) ||
    Boolean(
      recipientSelection?.source === "USER" &&
        coworkerRoster?.key === workspaceId &&
        coworkerRoster.status === "UNAVAILABLE",
    ) ||
    (primaryResolutionUnavailable && recipientSelection?.source !== "USER");
  const selectedOptionAvailable =
    recipientSelection?.coworkerId === null ||
    activeCoworkers.some((item) => item.coworker_id === recipientSelection?.coworkerId);
  const freshnessMessage =
    recipientSelection?.coworkerId && selectionCheck === "CHECKING"
      ? "Checking this Coworker’s current status…"
      : recipientSelection?.coworkerId && selectionCheck === "STALE"
        ? "This Coworker changed since selection. Review its latest settings before saving."
        : recipientSelection?.coworkerId && selectionCheck === "UNAVAILABLE"
          ? "This Coworker could not be checked in the selected Workspace. Your draft is preserved."
          : recipientSelection?.status === "ARCHIVED"
            ? "This Coworker is archived. Choose an active Coworker; LiteCowork will not switch automatically."
            : recipientSelection?.status === "PAUSED"
              ? "This Coworker is paused. Choose an active Coworker to save work from Home."
              : null;

  return (
    <div className="page-content home-content">
      <div className="home-heading">
        <div className="eyebrow">YOUR WORKSPACE</div>
        <h1>What should we work on?</h1>
        <p>Save work in this Workspace. Saved Tasks are not sent to an agent yet.</p>
      </div>

      {!workspace && (
        <WorkspaceFirstRun
          runtime={runtime}
          runtimeError={runtimeError}
          runtimeBusy={runtimeBusy}
          onStartRuntime={startRuntime}
          onRefreshRuntime={refreshRuntime}
          workspaceListState={workspaceListState}
          workspaceError={workspaceError}
          onRefreshWorkspaces={refreshWorkspaces}
          workspaceName={workspaceName}
          onWorkspaceNameChange={onWorkspaceNameChange}
          workspaceCreateBusy={workspaceCreateBusy}
          workspaceCreatePending={pendingWorkspaceRequest}
          onCreateWorkspace={createWorkspace}
          onOpenSettings={onSettings}
          workspacesCount={workspacesCount}
        />
      )}

      {workspace?.status === "ACTIVE" &&
        !primaryCoworkerId &&
        operatorReady &&
        coworkerRoster?.key === workspaceId &&
        coworkerRoster.status === "READY" && (
          <HomeCoworkerOnboarding
            key={workspaceId}
            api={coworkerApi}
            workspaceId={workspaceId}
            workspaceVersion={workspace.version}
            items={coworkerRoster.items}
            hasMore={coworkerRoster.nextCursor !== null}
            disabled={taskSaving || hasPendingTaskSave}
            onCreated={(coworker) =>
              setCoworkerRoster((current) =>
                current?.key === workspaceId
                  ? {
                      ...current,
                      items: [
                        ...current.items.filter((item) => item.coworker_id !== coworker.coworker_id),
                        coworker,
                      ],
                    }
                  : current,
              )
            }
            onPrimary={onWorkspaceUpdated}
            onManage={onOpenCoworkers}
          />
        )}

      {workspace && (
        <form
          className="composer-card"
          aria-label="Save a Task"
          onSubmit={(event) => {
            event.preventDefault();
            if (currentSelection && selectionReady) void onSaveTask(currentSelection);
          }}
        >
          <div className="composer-recipient">
            <span>For</span>
            {showCoworkerSelector ? (
              <select
                aria-label="Coworker for this Task"
                value={recipientSelection?.coworkerId ?? ""}
                disabled={taskSaving}
                onChange={(event) => chooseCoworker(event.target.value)}
              >
                <option value="">Workspace defaults</option>
                {recipientSelection?.coworkerId && !selectedOptionAvailable && (
                  <option value={recipientSelection.coworkerId} disabled>
                    {recipientSelection.name} ·{" "}
                    {recipientSelection.status === "ARCHIVED"
                      ? "Archived"
                      : recipientSelection.status === "PAUSED"
                        ? "Paused"
                        : selectionCheck === "UNAVAILABLE"
                          ? "Unavailable"
                          : "Not loaded"}
                  </option>
                )}
                {activeCoworkers.map((item) => (
                  <option key={item.coworker_id} value={item.coworker_id}>
                    {item.revision.name}
                    {item.is_primary ? " · Primary" : ""}
                  </option>
                ))}
              </select>
            ) : (
              <strong>{recipientLabel}</strong>
            )}
            {(primaryCoworkerId || activeCoworkers.length > 0) && (
              <button type="button" className="text-button" onClick={onOpenCoworkers}>
                Manage
              </button>
            )}
          </div>
          {coworkerRoster?.key === workspaceId && coworkerRoster.status === "LOADING" && (
            <p className="composer-selection-note" role="status">
              Loading Coworkers in this Workspace…
            </p>
          )}
          {coworkerRoster?.key === workspaceId && coworkerRoster.status === "UNAVAILABLE" && (
            <p className="composer-selection-note" role="status">
              {coworkerRoster.error}
            </p>
          )}
          {primaryResolutionUnavailable && recipientSelection?.source !== "USER" && (
            <p className="composer-selection-note is-warning" role="alert">
              The Workspace’s primary Coworker could not be confirmed. Choose another Coworker or
              Workspace defaults; the Task will not be reassigned automatically.
            </p>
          )}
          {coworkerRoster?.key === workspaceId && coworkerRoster.nextCursor && (
            <button
              className="text-button composer-load-more"
              type="button"
              disabled={rosterMoreBusy || taskSaving}
              onClick={() => void loadMoreCoworkers()}
            >
              {rosterMoreBusy ? "Loading Coworkers…" : "Load more Coworkers"}
            </button>
          )}
          {coworkerRoster?.key === workspaceId &&
            coworkerRoster.error &&
            coworkerRoster.status === "READY" && (
              <p className="composer-selection-note" role="status">
                {coworkerRoster.error}
              </p>
            )}
          {freshnessMessage && (
            <div
              className={`composer-selection-note${selectionCheck === "STALE" || recipientSelection?.status !== "ACTIVE" ? " is-warning" : ""}`}
              role="status"
            >
              <span>{freshnessMessage}</span>
              {recipientSelection?.coworkerId &&
                (selectionCheck === "STALE" || selectionCheck === "UNAVAILABLE") && (
                  <button
                    type="button"
                    className="text-button"
                    disabled={!operatorReady || refreshSelectionBusy || taskSaving}
                    onClick={() => void refreshCoworkerSelection()}
                  >
                    {refreshSelectionBusy ? "Checking…" : "Refresh selection"}
                  </button>
                )}
            </div>
          )}
          {selectionActionMessage && (
            <p className="composer-selection-note" role="status">
              {selectionActionMessage}
            </p>
          )}
          <label className="sr-only" htmlFor="task-draft">
            Describe what you want to work on
          </label>
          <textarea
            id="task-draft"
            value={draft}
            onChange={(event) => onDraftChange(event.target.value)}
            placeholder="Describe something you want to get done…"
            rows={3}
            maxLength={32768}
            disabled={taskSaving}
            aria-describedby="composer-status"
          />
          {taskInputs.length > 0 && (
            <ul className="task-input-chips" aria-label="Pinned Task inputs">
              {taskInputs.map((input) => (
                <li key={input.resourceId}>
                  <span aria-hidden="true">▤</span>
                  <span>
                    {input.displayName}
                    <small>Revision pinned</small>
                  </span>
                  <button
                    type="button"
                    className="icon-button"
                    aria-label={`Remove ${input.displayName} from Task inputs`}
                    disabled={taskSaving}
                    onClick={() => onRemoveTaskInput(input.resourceId)}
                  >
                    ×
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="composer-footer">
            <span id="composer-status" className="composer-hint">
              Saves a durable Task in {workspace?.name ?? "the selected Workspace"}
              {recipientSelection?.coworkerId
                ? ` with ${recipientSelection.name}’s selected settings`
                : " using Workspace defaults"}
              . The selected Coworker identity and revision are checked at save time. Selected
              Resources are pinned as inputs; no agent is started yet.
            </span>
            <div className="composer-actions">
              <button
                className="quiet-button"
                type="button"
                onClick={onOpenLibrary}
                disabled={taskSaving}
              >
                Add inputs
              </button>
              <button
                className="primary-button"
                type="submit"
                disabled={
                  taskSaving ||
                  !operatorReady ||
                  workspace?.status !== "ACTIVE" ||
                  !draft.trim() ||
                  !selectionReady ||
                  (hasPendingTaskSave && !pendingTaskRetryMatches)
                }
              >
                <span>
                  {taskSaving
                    ? "Saving…"
                    : pendingTaskRetryMatches
                      ? "Retry original save"
                      : "Save Task"}
                </span>
                <span aria-hidden="true">→</span>
              </button>
            </div>
          </div>
          {hasPendingTaskSave && pendingTaskRetryMatches && (
            <div className="composer-hint" role="status">
              A prior response was interrupted. Retrying uses the original Coworker and lead
              settings so LiteCowork can return the same saved Task.{" "}
              <button
                type="button"
                className="text-button"
                onClick={onOpenPendingTask}
                disabled={taskSaving}
              >
                Check Work first
              </button>
            </div>
          )}
          {hasPendingTaskSave && !pendingTaskRetryMatches && (
            <div className="composer-hint" role="alert">
              The current draft differs from an unresolved save. Check the original Workspace before
              starting separate work.{" "}
              <button
                type="button"
                className="text-button"
                onClick={onOpenPendingTask}
                disabled={taskSaving}
              >
                Open original Workspace Work
              </button>{" "}
              <button
                type="button"
                className="text-button"
                onClick={onClearPendingTaskAfterReview}
                disabled={taskSaving}
              >
                I checked Work; clear retry
              </button>
            </div>
          )}
          {!workspace?.defaultAgentBindingId && !recipientSelection?.coworkerId && (
            <p className="composer-hint">
              Choose and enable a lead agent in Settings, or set one on the selected Coworker,
              before saving a Task.{" "}
              <button type="button" className="text-button" onClick={onSettings}>
                Set up a lead agent
              </button>
            </p>
          )}
          {!operatorReady && (
            <p className="composer-hint">Start the local Runtime before saving work.</p>
          )}
          {taskSaveError && (
            <p className="inline-error" role="alert">
              {taskSaveError}
            </p>
          )}
        </form>
      )}

      {workspace && (
        <div className="setup-callout" role="status">
          <span className="callout-icon" aria-hidden="true">
            i
          </span>
          <div>
            <strong>
              {runtime?.processRunning && !runtime.operatorReady
                ? "Local Runtime process is starting"
                : runtime?.processRunning && runtime.state === "DEGRADED"
                  ? "Local Runtime is available; work execution is not"
                  : canOfferLocalRuntimeStart(runtime)
                    ? "Local Runtime is not running"
                    : "Local Runtime setup"}
            </strong>
            <p>
              {runtimeError ??
                (runtime?.processRunning && !runtime.operatorReady
                  ? "The daemon process exists, but the authenticated Operator API has not confirmed this Runtime incarnation yet."
                  : runtime?.state === "DEGRADED"
                    ? `Work remains blocked: ${runtime.blockers.join(", ") || "startup recovery is incomplete"}.`
                    : "Start the local Runtime to initialize encrypted local storage. It will report any services that are not ready.")}
            </p>
            {canOfferLocalRuntimeStart(runtime) ? (
              <button
                className="text-button"
                type="button"
                onClick={() => void startRuntime()}
                disabled={runtimeBusy}
              >
                {runtimeBusy ? "Starting Runtime…" : "Start local Runtime"}{" "}
                <span aria-hidden="true">→</span>
              </button>
            ) : (
              <button className="text-button" type="button" onClick={onSettings}>
                View Runtime details <span aria-hidden="true">→</span>
              </button>
            )}
          </div>
        </div>
      )}

      {workspace && (
        <div className="section-heading">
          <div>
            <h2>Recent work</h2>
            <p>Persisted Tasks in the selected Workspace.</p>
          </div>
          <button className="quiet-button" type="button" onClick={onOpenWork}>
            View all
          </button>
        </div>
      )}
      {workspace && (
        <TaskListPanel
          workspaceId={workspaceId}
          operatorReady={operatorReady}
          status={null}
          limit={5}
          compact
          onOpenTask={onOpenTask}
        />
      )}
    </div>
  );
}

export function PlaceholderPage({ page, onSettings }: { page: Page; onSettings: () => void }) {
  const content: Record<Page, { title: string; description: string }> = {
    Home: { title: "Home", description: "Your workspace overview." },
    Conversations: { title: "Conversations", description: "Saved local conversation history." },
    Recents: { title: "Recents", description: "Chats, Tasks, Goals and Artifacts from this Workspace." },
    Projects: { title: "Projects", description: "Browse the existing Workspaces on this device." },
    Work: {
      title: "Work",
      description:
        "Durable Tasks and their real progress will appear here after Task execution and the Operator API are integrated.",
    },
    Library: { title: "Library", description: "Saved files and committed Artifacts for this Workspace." },
    Discover: {
      title: "Discover",
      description:
        "Browse workspace skills and observed capability hosts. Catalog entries are not installation, authentication, or authorization.",
    },
    "Needs You": {
      title: "Needs You",
      description: "Review Workspace-scoped open items and their resolved source history.",
    },
    Ideas: {
      title: "Ideas",
      description:
        "Read-only proposals from approved Suggestion producers. Viewing an idea never starts work.",
    },
    Coworkers: { title: "Coworkers", description: "Workspace assistants and their saved settings." },
    Goals: { title: "Goals", description: "Workspace outcomes and their linked, evidence-based progress." },
    Notifications: {
      title: "Notifications",
      description: "Local delivery history and the policies that decide whether a settled outcome is announced.",
    },
    Routines: {
      title: "Routines",
      description: "Reusable work definitions. Saving a Routine does not schedule or run it.",
    },
    Automations: {
      title: "Automations",
      description: "Saved trigger definitions. Trigger hosting and Task creation are not available yet.",
    },
    Dashboard: {
      title: "Dashboard",
      description: "Pinnable Workspace status widgets read from served Runtime projections.",
    },
    Settings: {
      title: "Settings",
      description: "Local Runtime status and startup are available in the desktop shell.",
    },
  };
  const item = content[page];
  return (
    <div className="page-content subpage-content">
      <div className="eyebrow">LITE COWORK</div>
      <h1>{item.title}</h1>
      <div className="empty-panel subpage-panel">
        <div className="empty-icon" aria-hidden="true">
          {page === "Library" ? "▧" : page === "Needs You" ? "◇" : "▤"}
        </div>
        <h2>Nothing in {page.toLowerCase()} yet</h2>
        <p>{item.description}</p>
        <button className="text-button" type="button" onClick={onSettings}>
          View Runtime status <span aria-hidden="true">→</span>
        </button>
      </div>
    </div>
  );
}
