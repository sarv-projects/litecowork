import { useEffect, useRef, useState } from "react";
import { ConnectionDetail } from "./ConnectionDetail.tsx";
import type { ConnectionsApi } from "./desktop-connections-api.ts";
import {
  GITHUB_DEVICE_VERIFICATION_URI,
  connectGitHubAction,
  connectionStatusView,
  type ConnectionListItem,
  type DeviceAuthorizationPanel,
  type KeystoreProbe,
} from "./connections-state.ts";

type Props = {
  api: ConnectionsApi;
  onOpenNeedsYou?: () => void;
};

type LoadState =
  | { kind: "loading" }
  | { kind: "ready"; items: ConnectionListItem[] }
  | { kind: "error"; message: string };

type AuthState =
  | { kind: "idle" }
  | { kind: "starting" }
  | { kind: "pending"; panel: DeviceAuthorizationPanel }
  | { kind: "error"; message: string };

type ReadinessState =
  | { kind: "loading" }
  | { kind: "ready"; keystore: KeystoreProbe; appClientConfigured: boolean }
  | { kind: "error" };

export function ConnectionsPanel({ api, onOpenNeedsYou }: Props) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [readiness, setReadiness] = useState<ReadinessState>({ kind: "loading" });
  const [auth, setAuth] = useState<AuthState>({ kind: "idle" });
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);
  const pollTimer = useRef<number | null>(null);

  const connect = readiness.kind === "ready"
    ? connectGitHubAction(readiness.keystore, readiness.appClientConfigured)
    : connectGitHubAction("UNKNOWN", false);

  useEffect(() => {
    const controller = new AbortController();
    setLoad({ kind: "loading" });
    setReadiness({ kind: "loading" });
    void Promise.all([
      api.list(controller.signal),
      api.availability(controller.signal),
    ])
      .then(([page, availability]) => {
        if (controller.signal.aborted) return;
        setLoad({ kind: "ready", items: page.items });
        setReadiness({
          kind: "ready",
          keystore: availability.keystore,
          appClientConfigured: availability.appClientConfigured,
        });
      })
      .catch(() => {
        if (controller.signal.aborted) return;
        setLoad({
          kind: "error",
          message: "Account connections could not be read from the local Runtime.",
        });
        setReadiness({ kind: "error" });
      });
    return () => controller.abort();
  }, [api, retryNonce]);

  useEffect(() => {
    if (auth.kind !== "pending") {
      if (pollTimer.current !== null) {
        window.clearTimeout(pollTimer.current);
        pollTimer.current = null;
      }
      return undefined;
    }
    const panel = auth.panel;
    const delayMs = Math.max(panel.pollIntervalSeconds, 1) * 1000;
    pollTimer.current = window.setTimeout(() => {
      void api.poll(panel.authAttemptId, panel.version, crypto.randomUUID())
        .then(result => {
          if (result.kind === "AUTHORIZED") {
            setAuth({ kind: "idle" });
            setNotice("GitHub connection is CONNECTED.");
            setRetryNonce(current => current + 1);
            return;
          }
          if (result.kind === "TERMINAL") {
            setAuth({ kind: "error", message: `Device authorization ended (${result.state}).` });
            return;
          }
          setAuth({
            kind: "pending",
            panel: { ...panel, version: result.version },
          });
        })
        .catch(() => {
          setAuth({ kind: "error", message: "Device authorization poll failed. You can cancel and retry." });
        });
    }, delayMs);
    return () => {
      if (pollTimer.current !== null) {
        window.clearTimeout(pollTimer.current);
        pollTimer.current = null;
      }
    };
  }, [api, auth]);

  async function startConnect() {
    if (!connect.allowed || busy || auth.kind === "pending" || auth.kind === "starting") return;
    setBusy(true);
    setNotice(null);
    setAuth({ kind: "starting" });
    try {
      const requestId = crypto.randomUUID();
      const panel = await api.begin(requestId);
      setAuth({ kind: "pending", panel });
      try {
        await api.openVerificationUri();
      } catch {
        setNotice("Open the verification URI in your system browser, then enter the user code.");
      }
    } catch (cause) {
      setAuth({
        kind: "error",
        message: cause instanceof Error ? cause.message : "Connect GitHub could not start.",
      });
    } finally {
      setBusy(false);
    }
  }

  async function cancelAuth() {
    if (auth.kind !== "pending" || busy) return;
    setBusy(true);
    try {
      await api.cancel(auth.panel.authAttemptId, auth.panel.version, crypto.randomUUID());
      setAuth({ kind: "idle" });
      setNotice("Device authorization was cancelled.");
    } catch (cause) {
      setAuth({
        kind: "error",
        message: cause instanceof Error ? cause.message : "Cancel was refused.",
      });
    } finally {
      setBusy(false);
    }
  }

  async function disconnect(item: ConnectionListItem) {
    if (busy) return;
    const confirmed = window.confirm(
      `Disconnect ${item.externalProviderRef}? Local credentials are revoked; GitHub App authorization is a separate owner action.`,
    );
    if (!confirmed) return;
    setBusy(true);
    setNotice(null);
    try {
      await api.disconnect(item.connectionId, item.version, crypto.randomUUID());
      setSelectedId(null);
      setRetryNonce(current => current + 1);
      setNotice("Local connection was revoked. Complete remote revoke in GitHub Settings if still authorized.");
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : "Disconnect failed.");
    } finally {
      setBusy(false);
    }
  }

  const selected = load.kind === "ready"
    ? load.items.find(item => item.connectionId === selectedId) ?? null
    : null;

  return (
    <div className="discover-connections">
      <div className="discover-page__section-heading">
        <div>
          <h3>Account connections</h3>
          <p>Connect GitHub uses the fixed device verification URI. Package listings never create a Connection.</p>
        </div>
        <span className="discover-page__state-pill">Feature 006</span>
      </div>

      <div className="discover-connections__actions">
        <button
          type="button"
          className="discover-row__action"
          disabled={!connect.allowed || busy || auth.kind === "pending" || auth.kind === "starting"}
          aria-describedby="discover-connect-reason"
          onClick={() => void startConnect()}
        >
          {auth.kind === "starting" ? "Starting…" : "Connect GitHub"}
        </button>
        <small id="discover-connect-reason" className="discover-row__action-reason">
          {readiness.kind === "loading"
            ? "Checking keystore and GitHub App configuration…"
            : connect.allowed
              ? "Starts GitHub App device authorization for this Workspace."
              : connect.reason}
        </small>
      </div>

      {auth.kind === "pending" && (
        <section className="discover-connections__device" aria-label="GitHub device authorization">
          <h4>Complete sign-in in your browser</h4>
          <p>
            App: GitHub App · Permission summary: Issues write (exact grant still required for golden write) ·
            Verification URI: <code>{GITHUB_DEVICE_VERIFICATION_URI}</code>
          </p>
          <p className="discover-connections__user-code" aria-live="polite">
            User code: <strong>{auth.panel.userCode}</strong>{" "}
            <button
              type="button"
              onClick={() => void navigator.clipboard.writeText(auth.panel.userCode)}
            >
              Copy code
            </button>
          </p>
          <p>Expires at {auth.panel.expiresAt}. Do not share this code in chat or with an agent.</p>
          <div className="discover-connections__device-actions">
            <button type="button" disabled={busy} onClick={() => void api.openVerificationUri()}>
              Open verification page
            </button>
            <button type="button" disabled={busy} onClick={() => void cancelAuth()}>
              Cancel
            </button>
          </div>
        </section>
      )}

      {auth.kind === "error" && (
        <p className="discover-page__status discover-page__status--error" role="alert">{auth.message}</p>
      )}
      {notice && <p className="discover-page__status" role="status">{notice}</p>}

      {load.kind === "loading" && <p className="discover-page__status" role="status">Loading connections…</p>}
      {load.kind === "error" && (
        <div className="discover-page__status-card" role="alert">
          <p>{load.message}</p>
          <button type="button" onClick={() => setRetryNonce(current => current + 1)}>Retry</button>
        </div>
      )}
      {load.kind === "ready" && load.items.length === 0 && (
        <p className="discover-page__empty">No account connections in this Workspace yet.</p>
      )}
      {load.kind === "ready" && load.items.length > 0 && (
        <ul className="discover-page__list">
          {load.items.map(item => {
            const status = connectionStatusView(item.status);
            const selectedRow = selectedId === item.connectionId;
            return (
              <li key={item.connectionId} className={`discover-row discover-row--${status === "CONNECTED" ? "ok" : "warn"}`}>
                <div className="discover-row__body">
                  <span className="discover-row__kind">{item.externalProviderRef}</span>
                  <span className="discover-row__title">{item.accountRef ?? item.connectionId}</span>
                  <span className="discover-row__summary">Status: {status}</span>
                </div>
                <div className="discover-row__actions">
                  <button type="button" className="discover-row__details-toggle" onClick={() => setSelectedId(selectedRow ? null : item.connectionId)}>
                    {selectedRow ? "Hide detail" : "View detail"}
                  </button>
                  {(status === "CONNECTED" || status === "DEGRADED" || status === "REAUTH_REQUIRED") && (
                    <button type="button" className="discover-row__action" disabled={busy} onClick={() => void disconnect(item)}>
                      Disconnect
                    </button>
                  )}
                </div>
                {selectedRow && selected && (
                  <ConnectionDetail
                    api={api}
                    connection={selected}
                    onOpenNeedsYou={onOpenNeedsYou}
                  />
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
