import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { TaskArtifactOutputs } from "../artifacts/TaskArtifactOutputs";
import type { desktopArtifactApi } from "../artifacts/desktop-artifact-api";
import type { desktopCoworkerApi } from "../coworkers/desktop-coworker-api";
import { TaskPresentationPanel } from "../presentation/TaskPresentationPanel";
import { TaskResourceTextPreview } from "../resources/TaskResourceTextPreview";
import { TaskDelegationPolicySnapshot } from "./TaskDelegationPolicySnapshot";
import { TaskExecutionPanel } from "./TaskExecutionPanel";
import { TaskSpecRevisionHistory } from "./TaskSpecRevisionHistory";
import { desktopTaskExecutionApi } from "./desktop-task-execution-api";
import {
  isTaskPlanningReadinessFor,
  planningBlockerLabel,
  planningReadinessNoBlockersMessage,
  type TaskPlanningReadinessView,
} from "./planning-readiness";
import {
  TASK_STATUSES,
  formatTaskTime,
  resourceRefKey,
  stepStatusLabel,
  taskStatusLabel,
  type TaskDetailView,
  type TaskPageView,
  type TaskSpecRevisionReceiptView,
  type TaskStatus,
  type TaskSummaryView,
} from "./task-view-types";

export function WorkPage({
  selectedWorkspaceId,
  workspaceName,
  resourceNameCache,
  artifactApi,
  coworkerApi,
  operatorReady,
  initialTaskId,
  onOpenSourceConversation,
  onOpenNeedsYou,
}: {
  selectedWorkspaceId: string;
  workspaceName: string;
  resourceNameCache: Record<string, string>;
  artifactApi: ReturnType<typeof desktopArtifactApi>;
  coworkerApi: ReturnType<typeof desktopCoworkerApi>;
  operatorReady: boolean;
  initialTaskId: string | null;
  onOpenSourceConversation: (conversationId: string) => void;
  onOpenNeedsYou: (taskId: string) => void;
}) {
  const [status, setStatus] = useState<TaskStatus | "">("");
  const [openTaskId, setOpenTaskId] = useState<string | null>(initialTaskId);
  const [refreshToken, setRefreshToken] = useState(0);
  return (
    <div className="page-content subpage-content work-content">
      <div className="eyebrow">{workspaceName.toUpperCase()}</div>
      <div className="work-page-heading">
        <div>
          <h1>Work</h1>
          <p>Browse saved Tasks. Open a Task to see its plan and execution state.</p>
        </div>
        {!openTaskId && (
          <div className="work-list-controls">
            <label className="task-status-filter">
              Status
              <select
                value={status}
                onChange={(event) => setStatus(event.target.value as TaskStatus | "")}
                aria-label="Filter Tasks by exact status"
              >
                <option value="">All statuses</option>
                {TASK_STATUSES.map((item) => (
                  <option key={item} value={item}>
                    {taskStatusLabel(item)}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              className="quiet-button"
              onClick={() => setRefreshToken((value) => value + 1)}
              disabled={!operatorReady}
            >
              Refresh
            </button>
          </div>
        )}
      </div>
      {openTaskId ? (
        <TaskDetailPanel
          key={`${selectedWorkspaceId}:${openTaskId}`}
          workspaceId={selectedWorkspaceId}
          taskId={openTaskId}
          resourceNameCache={resourceNameCache}
          artifactApi={artifactApi}
          coworkerApi={coworkerApi}
          operatorReady={operatorReady}
          onBack={() => setOpenTaskId(null)}
          onOpenSourceConversation={onOpenSourceConversation}
          onOpenNeedsYou={onOpenNeedsYou}
        />
      ) : (
        <TaskListPanel
          workspaceId={selectedWorkspaceId}
          operatorReady={operatorReady}
          status={status || null}
          limit={50}
          refreshToken={refreshToken}
          onOpenTask={setOpenTaskId}
        />
      )}
    </div>
  );
}

export function TaskListPanel({
  workspaceId,
  operatorReady,
  status,
  limit,
  compact = false,
  refreshToken = 0,
  onOpenTask,
}: {
  workspaceId: string;
  operatorReady: boolean;
  status: TaskStatus | null;
  limit: number;
  compact?: boolean;
  refreshToken?: number;
  onOpenTask: (taskId: string) => void;
}) {
  const [items, setItems] = useState<TaskSummaryView[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [pageBusy, setPageBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshFailed, setRefreshFailed] = useState(false);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [lastLoadedAt, setLastLoadedAt] = useState<string | null>(null);
  const generation = useRef(0);
  const queryKey = JSON.stringify([workspaceId, status, limit]);
  const visibleItems = loadedKey === queryKey ? items : [];
  const stale = loadedKey === queryKey && visibleItems.length > 0 && (!operatorReady || refreshFailed);

  useEffect(() => {
    const currentGeneration = ++generation.current;
    let active = true;
    setPageBusy(false);
    setNextCursor(null);
    setError(null);
    setRefreshFailed(false);
    if (!workspaceId) {
      setLoadedKey(null);
      setItems([]);
      setLastLoadedAt(null);
      setBusy(false);
      return () => {
        active = false;
      };
    }
    if (!operatorReady) {
      setBusy(false);
      setPageBusy(false);
      setError(
        loadedKey === queryKey && items.length > 0
          ? "Local Runtime is offline. Showing the last Task list loaded in this window."
          : "Task browsing is unavailable while the local Runtime is offline.",
      );
      if (loadedKey !== queryKey) {
        setItems([]);
        setLoadedKey(null);
        setLastLoadedAt(null);
      }
      return () => {
        active = false;
      };
    }
    if (loadedKey !== queryKey) {
      setItems([]);
      setLoadedKey(null);
      setLastLoadedAt(null);
    }
    setBusy(true);
    void invoke<TaskPageView>("list_tasks", { workspaceId, status, cursor: null, limit })
      .then((page) => {
        if (!active || generation.current !== currentGeneration) return;
        setItems(page.items);
        setNextCursor(page.nextCursor);
        setLoadedKey(queryKey);
        setLastLoadedAt(new Date().toISOString());
        setRefreshFailed(false);
        setError(null);
      })
      .catch((failure) => {
        if (!active || generation.current !== currentGeneration) return;
        setRefreshFailed(loadedKey === queryKey && items.length > 0);
        setError(
          typeof failure === "string"
            ? failure
            : "Task list could not be loaded from the local Runtime.",
        );
      })
      .finally(() => {
        if (active && generation.current === currentGeneration) setBusy(false);
      });
    return () => {
      active = false;
    };
  }, [workspaceId, operatorReady, status, limit, queryKey, refreshToken]);

  const loadMore = async () => {
    if (!workspaceId || !operatorReady || !nextCursor || pageBusy || loadedKey !== queryKey) return;
    const currentGeneration = generation.current;
    setPageBusy(true);
    setError(null);
    try {
      const page = await invoke<TaskPageView>("list_tasks", {
        workspaceId,
        status,
        cursor: nextCursor,
        limit,
      });
      if (generation.current !== currentGeneration) return;
      setItems((current) => [...current, ...page.items]);
      setNextCursor(page.nextCursor);
      setLastLoadedAt(new Date().toISOString());
    } catch (failure) {
      if (generation.current === currentGeneration) {
        setError(typeof failure === "string" ? failure : "More Tasks could not be loaded.");
      }
    } finally {
      if (generation.current === currentGeneration) setPageBusy(false);
    }
  };

  if (!workspaceId) {
    return (
      <div className="task-empty-state">
        <h2>Select a Workspace</h2>
        <p>Choose or create a Workspace in Settings to browse its saved Tasks.</p>
      </div>
    );
  }
  return (
    <section
      className={`task-list-panel ${compact ? "compact" : ""}`}
      aria-label={compact ? "Recent Tasks" : "Task list"}
    >
      {error && (
        <p className={stale ? "task-stale-note" : "inline-error"} role="status">
          {stale
            ? `Showing the last Task list loaded ${lastLoadedAt ? formatTaskTime(lastLoadedAt) : "earlier"}. ${error}`
            : error}
        </p>
      )}
      {busy && visibleItems.length === 0 ? (
        <div className="task-loading" role="status">
          Loading saved Tasks…
        </div>
      ) : visibleItems.length > 0 ? (
        <>
          <ul className="task-list">
            {visibleItems.map((task) => (
              <li key={task.taskId}>
                <button type="button" className="task-row" onClick={() => onOpenTask(task.taskId)}>
                  <span
                    className={`task-status-mark status-${task.status.toLowerCase()}`}
                    aria-hidden="true"
                  />
                  <span className="task-row-content">
                    <strong>{task.objective || "Untitled Task"}</strong>
                    <small>
                      {taskStatusLabel(task.status)} · Task updated {formatTaskTime(task.updatedAt)}
                    </small>
                  </span>
                  <span className="task-row-arrow" aria-hidden="true">
                    ›
                  </span>
                </button>
              </li>
            ))}
          </ul>
          {!compact && nextCursor && (
            <div className="load-more-row">
              <button
                type="button"
                className="quiet-button"
                onClick={() => void loadMore()}
                disabled={pageBusy || !operatorReady}
              >
                {pageBusy ? "Loading…" : "Load more"}
              </button>
            </div>
          )}
          {compact && nextCursor && (
            <p className="task-more-hint">Showing the 5 most recent Tasks.</p>
          )}
        </>
      ) : busy ? null : error ? (
        <div className="task-empty-state">
          <h2>Tasks could not be loaded</h2>
          <p>Check the local Runtime connection, then return to Work to refresh.</p>
        </div>
      ) : (
        <div className="task-empty-state">
          <h2>{status ? `No ${taskStatusLabel(status).toLowerCase()} Tasks` : "No saved Tasks yet"}</h2>
          <p>
            {status
              ? "Try another status filter to find saved work."
              : "Use the Home composer to save a Task in this Workspace."}
          </p>
        </div>
      )}
    </section>
  );
}

export function TaskDetailPanel({
  workspaceId,
  taskId,
  resourceNameCache,
  artifactApi,
  coworkerApi,
  operatorReady,
  onBack,
  onOpenSourceConversation,
  onOpenNeedsYou,
}: {
  workspaceId: string;
  taskId: string;
  resourceNameCache: Record<string, string>;
  artifactApi: ReturnType<typeof desktopArtifactApi>;
  coworkerApi: ReturnType<typeof desktopCoworkerApi>;
  operatorReady: boolean;
  onBack: () => void;
  onOpenSourceConversation: (conversationId: string) => void;
  onOpenNeedsYou: (taskId: string) => void;
}) {
  const [task, setTask] = useState<TaskDetailView | null>(null);
  const [originCoworkerName, setOriginCoworkerName] = useState<string | null>(null);
  const [originCoworkerLoading, setOriginCoworkerLoading] = useState(false);
  const [originCoworkerUnavailable, setOriginCoworkerUnavailable] = useState(false);
  const [planningReadiness, setPlanningReadiness] = useState<TaskPlanningReadinessView | null>(null);
  const [planningReadinessBusy, setPlanningReadinessBusy] = useState(false);
  const [planningReadinessError, setPlanningReadinessError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [editingObjective, setEditingObjective] = useState(false);
  const [objectiveDraft, setObjectiveDraft] = useState("");
  const [objectiveSaving, setObjectiveSaving] = useState(false);
  const [objectiveError, setObjectiveError] = useState<string | null>(null);
  const [objectiveSaved, setObjectiveSaved] = useState<string | null>(null);
  const pendingEdit = useRef<{ key: string; requestId: string } | null>(null);
  const objectiveEditTrigger = useRef<HTMLButtonElement | null>(null);
  const wasEditingObjective = useRef(false);
  const [lastLoadedAt, setLastLoadedAt] = useState<string | null>(null);
  const [detailReload, setDetailReload] = useState(0);
  const generation = useRef(0);
  const readinessGeneration = useRef(0);
  const visibleTask = task?.taskId === taskId && task.workspaceId === workspaceId ? task : null;
  const originCoworkerId = visibleTask?.originCoworkerId ?? null;
  const originCoworkerRevision = visibleTask?.originCoworkerRevision ?? null;
  const taskExecutionApi = useMemo(
    () => (workspaceId && taskId ? desktopTaskExecutionApi(workspaceId, taskId) : null),
    [workspaceId, taskId],
  );
  const windowsProviderUnavailable =
    planningReadiness?.blockers.includes("WINDOWS_ENVIRONMENT_PROVIDER_UNAVAILABLE") === true;

  useEffect(() => {
    const currentGeneration = ++generation.current;
    readinessGeneration.current += 1;
    setPlanningReadiness(null);
    setPlanningReadinessError(null);
    setPlanningReadinessBusy(false);
    let active = true;
    setError(null);
    if (!workspaceId || !taskId) {
      setTask(null);
      setBusy(false);
      return () => {
        active = false;
      };
    }
    if (!operatorReady) {
      setBusy(false);
      setError(
        visibleTask
          ? `Local Runtime is offline. Showing the Task details last loaded ${lastLoadedAt ? formatTaskTime(lastLoadedAt) : "earlier"}.`
          : "Task details are unavailable while the local Runtime is offline.",
      );
      return () => {
        active = false;
      };
    }
    setBusy(true);
    void invoke<TaskDetailView>("get_task", { workspaceId, taskId })
      .then((view) => {
        if (!active || generation.current !== currentGeneration) return;
        if (view.workspaceId !== workspaceId || view.taskId !== taskId) {
          throw new Error("Task details do not match the selected Workspace and Task.");
        }
        setTask(view);
        setLastLoadedAt(new Date().toISOString());
        setError(null);
      })
      .catch((failure) => {
        if (!active || generation.current !== currentGeneration) return;
        setTask(null);
        setError(
          typeof failure === "string"
            ? failure
            : "Task details could not be loaded from the local Runtime.",
        );
      })
      .finally(() => {
        if (active && generation.current === currentGeneration) setBusy(false);
      });
    return () => {
      active = false;
    };
  }, [workspaceId, taskId, operatorReady, detailReload]);

  useEffect(() => {
    const controller = new AbortController();
    let active = true;
    setOriginCoworkerName(null);
    setOriginCoworkerUnavailable(false);
    if (!originCoworkerId || originCoworkerRevision === null) {
      setOriginCoworkerLoading(false);
      return () => {
        active = false;
      };
    }
    if (!operatorReady)
      return () => {
        active = false;
      };
    setOriginCoworkerLoading(true);
    void coworkerApi
      .getRevision(originCoworkerId, originCoworkerRevision, controller.signal)
      .then((revision) => {
        if (!active || controller.signal.aborted) return;
        if (
          revision.coworker_id !== originCoworkerId ||
          revision.revision !== originCoworkerRevision
        ) {
          throw new Error("Coworker revision identity mismatch.");
        }
        setOriginCoworkerName(revision.definition.name);
      })
      .catch(() => {
        if (active && !controller.signal.aborted) setOriginCoworkerUnavailable(true);
      })
      .finally(() => {
        if (active && !controller.signal.aborted) setOriginCoworkerLoading(false);
      });
    return () => {
      active = false;
      controller.abort();
    };
  }, [coworkerApi, operatorReady, originCoworkerId, originCoworkerRevision]);

  useEffect(() => {
    if (wasEditingObjective.current && !editingObjective) objectiveEditTrigger.current?.focus();
    wasEditingObjective.current = editingObjective;
  }, [editingObjective]);

  const reloadTask = async () => {
    if (!operatorReady) return;
    readinessGeneration.current += 1;
    setPlanningReadiness(null);
    setPlanningReadinessError(null);
    setPlanningReadinessBusy(false);
    setBusy(true);
    setObjectiveError(null);
    try {
      const latest = await invoke<TaskDetailView>("get_task", { workspaceId, taskId });
      if (latest.workspaceId !== workspaceId || latest.taskId !== taskId) {
        throw new Error("Task details belong to a different Workspace.");
      }
      setTask(latest);
      setObjectiveDraft(latest.objective);
      setLastLoadedAt(new Date().toISOString());
      setEditingObjective(false);
      setObjectiveSaved(null);
      pendingEdit.current = null;
    } catch (failure) {
      setObjectiveError(
        typeof failure === "string"
          ? failure
          : failure instanceof Error
            ? failure.message
            : "Task details could not be refreshed.",
      );
    } finally {
      setBusy(false);
    }
  };

  const checkPlanningReadiness = async () => {
    if (!visibleTask || !operatorReady || planningReadinessBusy) return;
    const checkedTask = visibleTask;
    const currentGeneration = ++readinessGeneration.current;
    setPlanningReadiness(null);
    setPlanningReadinessError(null);
    setPlanningReadinessBusy(true);
    try {
      const result: unknown = await invoke("get_task_planning_readiness", {
        workspaceId,
        taskId,
        expectedTaskVersion: checkedTask.taskVersion,
      });
      if (readinessGeneration.current !== currentGeneration) return;
      if (
        !isTaskPlanningReadinessFor(result, {
          taskId,
          taskVersion: checkedTask.taskVersion,
          taskSpecRevision: checkedTask.currentSpecRevision,
          taskStatus: checkedTask.status,
        })
      ) {
        throw new Error(
          "Task changed or the Runtime returned an unsupported readiness result. Reload the Task and try again.",
        );
      }
      setPlanningReadiness(result);
    } catch (failure) {
      if (readinessGeneration.current === currentGeneration) {
        setPlanningReadinessError(
          typeof failure === "string"
            ? failure
            : failure instanceof Error
              ? failure.message
              : "Planning readiness could not be checked.",
        );
      }
    } finally {
      if (readinessGeneration.current === currentGeneration) setPlanningReadinessBusy(false);
    }
  };

  useEffect(() => {
    if (!visibleTask || !operatorReady) return;
    const checkedTask = visibleTask;
    const currentGeneration = ++readinessGeneration.current;
    let active = true;
    setPlanningReadinessError(null);
    setPlanningReadinessBusy(true);
    void invoke("get_task_planning_readiness", {
      workspaceId,
      taskId,
      expectedTaskVersion: checkedTask.taskVersion,
    })
      .then((result: unknown) => {
        if (!active || readinessGeneration.current !== currentGeneration) return;
        if (
          isTaskPlanningReadinessFor(result, {
            taskId,
            taskVersion: checkedTask.taskVersion,
            taskSpecRevision: checkedTask.currentSpecRevision,
            taskStatus: checkedTask.status,
          })
        ) {
          setPlanningReadiness(result);
        }
      })
      .catch(() => {
        // Keep manual Check readiness available if auto-probe fails transiently.
      })
      .finally(() => {
        if (active && readinessGeneration.current === currentGeneration) {
          setPlanningReadinessBusy(false);
        }
      });
    return () => {
      active = false;
    };
  }, [
    workspaceId,
    taskId,
    operatorReady,
    visibleTask?.taskVersion,
    visibleTask?.currentSpecRevision,
    visibleTask?.status,
  ]);

  const saveObjective = async () => {
    if (!visibleTask || objectiveSaving || !operatorReady) return;
    const objective = objectiveDraft.trim();
    if (!objective || new TextEncoder().encode(objective).length > 32 * 1024) {
      setObjectiveError("Enter an objective within the 32 KB limit.");
      return;
    }
    if (objective === visibleTask.objective) {
      setObjectiveError("Make a change before saving a new specification revision.");
      return;
    }
    const key = JSON.stringify([
      workspaceId,
      taskId,
      visibleTask.taskVersion,
      visibleTask.currentSpecRevision,
      objective,
    ]);
    let request = pendingEdit.current;
    if (!request || request.key !== key) {
      request = { key, requestId: crypto.randomUUID() };
      pendingEdit.current = request;
    }
    setObjectiveSaving(true);
    setObjectiveError(null);
    setObjectiveSaved(null);
    try {
      const receipt = await invoke<TaskSpecRevisionReceiptView>("revise_task_spec", {
        workspaceId,
        taskId,
        expectedTaskVersion: visibleTask.taskVersion,
        parentRevision: visibleTask.currentSpecRevision,
        objective,
        requestId: request.requestId,
      });
      if (
        receipt.taskId !== taskId ||
        receipt.revision !== visibleTask.currentSpecRevision + 1 ||
        receipt.objective !== objective ||
        receipt.delegationPolicySnapshot === null
      ) {
        throw new Error("Local Runtime returned a revision that does not match this edit.");
      }
      const latest = await invoke<TaskDetailView>("get_task", { workspaceId, taskId });
      if (
        latest.workspaceId !== workspaceId ||
        latest.taskId !== taskId ||
        latest.currentSpecRevision < receipt.revision ||
        (latest.currentSpecRevision === receipt.revision &&
          JSON.stringify(latest.delegationPolicySnapshot) !==
            JSON.stringify(receipt.delegationPolicySnapshot))
      ) {
        throw new Error(
          "The edit was saved, but the latest Task state could not be confirmed. Reload the Task before continuing.",
        );
      }
      readinessGeneration.current += 1;
      setPlanningReadiness(null);
      setPlanningReadinessError(null);
      setTask(latest);
      setObjectiveDraft(latest.objective);
      setLastLoadedAt(new Date().toISOString());
      setEditingObjective(false);
      setObjectiveSaved(
        latest.currentSpecRevision === receipt.revision
          ? `Saved as specification revision ${receipt.revision}.`
          : `Saved revision ${receipt.revision}; a newer revision is now current.`,
      );
      pendingEdit.current = null;
    } catch (failure) {
      setObjectiveError(
        typeof failure === "string"
          ? failure
          : failure instanceof Error
            ? failure.message
            : "Task objective could not be saved. Retry the unchanged edit to reconcile the request.",
      );
    } finally {
      setObjectiveSaving(false);
    }
  };

  return (
    <section className="task-detail-panel" aria-label="Task details">
      <button type="button" className="text-button task-back-button" onClick={onBack}>
        ← Back to Work
      </button>
      {error && (
        <p className="task-stale-note" role="status">
          {error}
        </p>
      )}
      {objectiveError && (
        <p className="task-stale-note" role="alert">
          {objectiveError}{" "}
          <button
            type="button"
            className="text-button"
            onClick={() => void reloadTask()}
            disabled={!operatorReady || busy}
          >
            Reload latest Task
          </button>
        </p>
      )}
      {objectiveSaved && (
        <p className="task-edit-success" role="status">
          {objectiveSaved}
        </p>
      )}
      {busy && !visibleTask ? (
        <div className="task-loading" role="status">
          Loading Task details…
        </div>
      ) : visibleTask ? (
        <>
          <div className="task-detail-heading">
            <span className="status-pill">{taskStatusLabel(visibleTask.status)}</span>
            <small>Task {visibleTask.taskId}</small>
          </div>
          {visibleTask.status === "COMPLETED" && (
            <p className="task-verification-note">
              Completed means the Task reached a terminal successful state. Outputs are not verified
              in this view.
            </p>
          )}
          {editingObjective ? (
            <form
              className="task-objective-editor"
              onSubmit={(event) => {
                event.preventDefault();
                void saveObjective();
              }}
            >
              <label htmlFor="task-objective-edit">Objective</label>
              <textarea
                id="task-objective-edit"
                value={objectiveDraft}
                onChange={(event) => {
                  setObjectiveDraft(event.target.value);
                  setObjectiveError(null);
                  setObjectiveSaved(null);
                }}
                maxLength={32_768}
                autoFocus
              />
              <div className="task-objective-actions">
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    setObjectiveDraft(visibleTask.objective);
                    setEditingObjective(false);
                    setObjectiveError(null);
                  }}
                  disabled={objectiveSaving}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="primary-button"
                  disabled={
                    objectiveSaving ||
                    !operatorReady ||
                    !objectiveDraft.trim() ||
                    objectiveDraft.trim() === visibleTask.objective
                  }
                >
                  {objectiveSaving ? "Saving…" : "Save revision"}
                </button>
              </div>
            </form>
          ) : (
            <div className="task-objective-heading">
              <h2>{visibleTask.objective || "Untitled Task"}</h2>
              {visibleTask.status === "READY" && visibleTask.currentPlanRevision === null && (
                <button
                  ref={objectiveEditTrigger}
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    setObjectiveDraft(visibleTask.objective);
                    setEditingObjective(true);
                    setObjectiveError(null);
                    setObjectiveSaved(null);
                  }}
                >
                  Edit objective
                </button>
              )}
            </div>
          )}
          {visibleTask.originCoworkerId && visibleTask.originCoworkerRevision !== null && (
            <p className="task-detail-note" aria-live="polite">
              {originCoworkerName
                ? `For ${originCoworkerName} · Coworker settings revision ${visibleTask.originCoworkerRevision} pinned when this Task was created.`
                : originCoworkerLoading
                  ? `Loading the Coworker settings pinned to this Task…`
                  : originCoworkerUnavailable
                    ? `Coworker settings at creation are unavailable · revision ${visibleTask.originCoworkerRevision}.`
                    : `Coworker settings revision ${visibleTask.originCoworkerRevision} pinned when this Task was created.`}
            </p>
          )}
          {visibleTask.conversationId && (
            <p className="task-detail-note task-conversation-origin">
              Created from a completed Conversation reply.
              <button
                type="button"
                className="text-button"
                onClick={() => onOpenSourceConversation(visibleTask.conversationId!)}
              >
                Open source Conversation
              </button>
            </p>
          )}
          <p className="task-detail-note">
            {visibleTask.currentPlanRevision === null
              ? "No accepted plan is currently saved for this Task."
              : "A plan is saved for this Task. Open details to review its Steps and pinned inputs."}
          </p>
          {visibleTask.currentPlanRevision === null && (
            <section className="task-planning-readiness" aria-label="Local planning readiness">
              <div className="task-planning-readiness-heading">
                <div>
                  <h3>Planning availability</h3>
                  <p>This check is read-only. It does not start planning or an agent.</p>
                </div>
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => void checkPlanningReadiness()}
                  disabled={!operatorReady || planningReadinessBusy}
                >
                  {planningReadinessBusy ? "Checking…" : "Check readiness"}
                </button>
              </div>
              {planningReadinessError && (
                <p className="task-stale-note" role="alert">
                  {planningReadinessError}{" "}
                  <button
                    type="button"
                    className="text-button"
                    onClick={() => void reloadTask()}
                    disabled={!operatorReady || busy}
                  >
                    Reload Task
                  </button>
                </p>
              )}
              {planningReadiness && (
                <div
                  className="task-planning-readiness-result"
                  role="status"
                  aria-live="polite"
                >
                  <p>
                    Checked {formatTaskTime(planningReadiness.observedAt)} for Task version{" "}
                    {planningReadiness.taskVersion}.
                  </p>
                  {planningReadiness.blockers.length === 0 ? (
                    <p>
                      {planningReadinessNoBlockersMessage(
                        planningReadiness.blockers,
                        planningReadiness.dispatchAvailable,
                      )}
                    </p>
                  ) : (
                    <ul>
                      {planningReadiness.blockers.map((blocker) => (
                        <li key={blocker}>{planningBlockerLabel(blocker)}</li>
                      ))}
                    </ul>
                  )}
                  {planningReadiness.blockers.length > 0 && (
                    <p>
                      Planning dispatch is unavailable; this result does not authorize or start
                      work.
                    </p>
                  )}
                </div>
              )}
            </section>
          )}
          <details className="task-work-details task-delegation-policy-disclosure">
            <summary>
              <span>Delegation policy</span>
              <small>
                {visibleTask.delegationPolicySnapshot
                  ? `Workspace settings revision ${visibleTask.delegationPolicySnapshot.workspace_settings_revision} · ${visibleTask.delegationPolicySnapshot.source === "WORKSPACE_DEFAULT" ? "Workspace defaults" : "Coworker override"}`
                  : "Unavailable for this older Task"}
              </small>
            </summary>
            <TaskDelegationPolicySnapshot snapshot={visibleTask.delegationPolicySnapshot} />
          </details>
          <details className="task-work-details">
            <summary>
              <span>Work details</span>
              <small>
                {visibleTask.plannedSteps.length}{" "}
                {visibleTask.plannedSteps.length === 1 ? "step" : "steps"} ·{" "}
                {visibleTask.inputRefs.length}{" "}
                {visibleTask.inputRefs.length === 1 ? "input" : "inputs"}
              </small>
            </summary>
            <dl className="task-detail-meta">
              <div>
                <dt>Created</dt>
                <dd>{formatTaskTime(visibleTask.createdAt)}</dd>
              </div>
              <div>
                <dt>Last updated</dt>
                <dd>{formatTaskTime(visibleTask.updatedAt)}</dd>
              </div>
              <div>
                <dt>Task specification</dt>
                <dd>Revision {visibleTask.currentSpecRevision}</dd>
              </div>
              <div>
                <dt>Current plan</dt>
                <dd>
                  {visibleTask.currentPlanRevision
                    ? `Revision ${visibleTask.currentPlanRevision}`
                    : "None accepted"}
                </dd>
              </div>
            </dl>
            <section className="task-input-list" aria-label="Pinned Task inputs">
              <h3>
                Inputs <span>{visibleTask.inputRefs.length}</span>
              </h3>
              {visibleTask.inputRefs.length === 0 ? (
                <p>No inputs are pinned to this Task.</p>
              ) : (
                <ul>
                  {visibleTask.inputRefs.map((input) => (
                    <li key={resourceRefKey(input)}>
                      <strong>
                        {resourceNameCache[resourceRefKey(input)] ?? `Resource ${input.resourceId}`}
                      </strong>
                      <small>Exact revision pinned · {input.revisionId}</small>
                      <TaskResourceTextPreview
                        workspaceId={workspaceId}
                        input={{
                          workspaceId: input.workspaceId,
                          resourceId: input.resourceId,
                          revisionId: input.revisionId,
                          displayName:
                            resourceNameCache[resourceRefKey(input)] ??
                            `Resource ${input.resourceId}`,
                        }}
                      />
                    </li>
                  ))}
                </ul>
              )}
            </section>
            {visibleTask.currentPlanRevision !== null && (
              <section className="task-plan-list" aria-label="Task plan steps">
                <div className="task-plan-heading">
                  <h3>Plan steps</h3>
                  <span>Revision {visibleTask.currentPlanRevision}</span>
                </div>
                {visibleTask.planIsStale && (
                  <p className="task-plan-stale" role="status">
                    This plan uses Task specification revision {visibleTask.planSpecRevision}; the
                    current specification is revision {visibleTask.currentSpecRevision}.
                  </p>
                )}
                <ol>
                  {visibleTask.plannedSteps.map((step) => (
                    <li key={step.stepId}>
                      <span
                        className={`task-step-mark step-${step.status.toLowerCase()}`}
                        aria-hidden="true"
                      />
                      <div>
                        <strong>{step.title}</strong>
                        <small>{stepStatusLabel(step.status)}</small>
                        <p>{step.objective}</p>
                      </div>
                    </li>
                  ))}
                </ol>
                <p className="task-detail-note">
                  These are persisted plan Steps. Attempt and Effect controls appear in Execution
                  below.
                </p>
              </section>
            )}
          </details>
          {taskExecutionApi && (
            <TaskExecutionPanel
              key={`${workspaceId}:${taskId}:execution`}
              api={taskExecutionApi}
              operatorReady={operatorReady}
              taskStatus={visibleTask.status}
              taskVersion={visibleTask.taskVersion}
              taskSpecRevision={visibleTask.currentSpecRevision}
              allowedCommands={visibleTask.allowedCommands}
              currentPlanRevision={visibleTask.currentPlanRevision}
              plannedStepIds={visibleTask.plannedSteps.map((step) => step.stepId)}
              windowsProviderUnavailable={windowsProviderUnavailable}
              onTaskMutated={() => void reloadTask()}
              onOpenNeedsYou={() => onOpenNeedsYou(taskId)}
            />
          )}
          <TaskSpecRevisionHistory
            workspaceId={workspaceId}
            taskId={taskId}
            currentRevision={visibleTask.currentSpecRevision}
            operatorReady={operatorReady}
            taskBusy={busy}
            taskEditing={editingObjective || objectiveSaving || pendingEdit.current !== null}
            onRefreshTask={() => void reloadTask()}
          />
          <TaskArtifactOutputs
            key={`${workspaceId}:${taskId}`}
            api={artifactApi}
            workspaceId={workspaceId}
            taskId={taskId}
            operatorReady={operatorReady}
          />
          <TaskPresentationPanel
            key={`${workspaceId}:${taskId}`}
            workspaceId={workspaceId}
            taskId={taskId}
            taskVersion={visibleTask.taskVersion}
            operatorReady={operatorReady}
          />
        </>
      ) : busy ? null : (
        <div className="task-empty-state">
          <h2>Task details unavailable</h2>
          <p>{error ?? "The Task could not be loaded from this Workspace."}</p>
          <button
            className="quiet-button"
            type="button"
            onClick={() => setDetailReload((value) => value + 1)}
            disabled={!operatorReady}
          >
            Retry Task details
          </button>
        </div>
      )}
    </section>
  );
}
