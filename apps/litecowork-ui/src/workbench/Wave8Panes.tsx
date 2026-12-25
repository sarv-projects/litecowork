import { useEffect, useState } from "react";
import {
  wave8BrainGet,
  wave8BrainPut,
  wave8CdpDiscover,
  wave8CuaObserve,
  wave8CuaTakeover,
  wave8GetStatus,
  wave8TerminalExec,
  type Wave8BrainFile,
  type Wave8CdpDiscoverResponse,
  type Wave8CuaObserveResponse,
  type Wave8StatusResponse,
  type Wave8TerminalExecResponse,
} from "./wave8-live-api";
import { buildApprovalBubbleSpec } from "./wave8-streaming-ui";

export function Wave8LiveTerminalPane({ platform }: { platform: string }) {
  const [command, setCommand] = useState("");
  const [cwd, setCwd] = useState("");
  const [running, setRunning] = useState(false);
  const [status, setStatus] = useState<Wave8StatusResponse | null>(null);
  const [history, setHistory] = useState<Array<{ cmd: string; res: Wave8TerminalExecResponse }>>([]);

  useEffect(() => {
    let active = true;
    wave8GetStatus().then((s) => { if (active) setStatus(s); }).catch(() => {});
    return () => { active = false; };
  }, []);

  const handleRun = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = command.trim();
    if (!trimmed || running) return;
    setRunning(true);
    try {
      const res = await wave8TerminalExec(trimmed, cwd.trim() || undefined);
      setHistory((prev) => [...prev, { cmd: trimmed, res }]);
      setCommand("");
    } finally {
      setRunning(false);
    }
  };

  const b35 = status?.b35_windows_isolation;
  const isWin = /win/i.test(platform);

  return (
    <section className="workbench-tab-content workbench-terminal-view" aria-label="Terminal">
      <div className="terminal-header-bar">
        <div className="terminal-badges">
          <span className="terminal-shell-badge">
            {isWin ? "PowerShell (B-35 Isolated)" : "POSIX Shell (Isolated)"}
          </span>
          {b35 && (
            <span className="terminal-shell-badge" data-testid="b35-isolation-badge">
              {b35.b35_enforced ? `B-35 Active (${b35.provider_kind})` : `Probe: ${b35.detail}`}
            </span>
          )}
          {status?.production_providers && (
            <span className="terminal-shell-badge" data-testid="byoa-providers-badge">
              BYOA: {status.production_providers.join(", ")}
            </span>
          )}
        </div>
      </div>

      <form className="wave8-terminal-form" onSubmit={handleRun} style={{ display: "flex", gap: "6px", padding: "8px" }}>
        <input
          type="text"
          aria-label="Working directory (optional)"
          placeholder="CWD (optional)"
          value={cwd}
          onChange={(e) => setCwd(e.target.value)}
          style={{ width: "160px" }}
        />
        <input
          type="text"
          aria-label="Terminal command"
          placeholder="Enter command to run in daemon-hosted terminal..."
          value={command}
          onChange={(e) => setCommand(e.target.value)}
          style={{ flex: 1 }}
        />
        <button type="submit" disabled={running || !command.trim()}>
          {running ? "Running..." : "Run"}
        </button>
      </form>

      <div className="wave8-terminal-output" style={{ padding: "8px", overflowY: "auto", fontFamily: "monospace", fontSize: "12px" }}>
        {history.length === 0 ? (
          <p role="status">
            Daemon-hosted B-35 isolated terminal ready. Commands run with secret-token stripping and 6-layer redaction.
          </p>
        ) : (
          history.map((entry, idx) => (
            <div key={idx} style={{ marginBottom: "10px", borderBottom: "1px solid rgba(128,128,128,0.2)", paddingBottom: "8px" }}>
              <div><strong>$ {entry.cmd}</strong> <span>(exit {entry.res.exit_code}, {entry.res.duration_ms} ms)</span></div>
              {entry.res.stdout && <pre style={{ whiteSpace: "pre-wrap", margin: "4px 0" }}>{entry.res.stdout}</pre>}
              {entry.res.stderr && <pre style={{ whiteSpace: "pre-wrap", margin: "4px 0", color: "#d9534f" }}>{entry.res.stderr}</pre>}
            </div>
          ))
        )}
      </div>
    </section>
  );
}

export function Wave8DesktopLiveViewPane() {
  const [liveMode, setLiveMode] = useState<"AgentDriving" | "UserTakeover" | "Paused">("AgentDriving");
  const [nonCapturable, setNonCapturable] = useState(true);
  const [observing, setObserving] = useState(false);
  const [snapshot, setSnapshot] = useState<Wave8CuaObserveResponse | null>(null);

  const handleObserve = async () => {
    setObserving(true);
    try {
      const res = await wave8CuaObserve(16);
      setSnapshot(res);
    } finally {
      setObserving(false);
    }
  };

  const handleToggleTakeover = async () => {
    const next = liveMode === "UserTakeover" ? "AgentDriving" : "UserTakeover";
    const res = await wave8CuaTakeover(next);
    setLiveMode(res.live_view_mode);
    setNonCapturable(res.non_capturable_active);
  };

  const handlePause = async () => {
    const res = await wave8CuaTakeover("Paused");
    setLiveMode(res.live_view_mode);
    setNonCapturable(res.non_capturable_active);
  };

  return (
    <section className="workbench-computer-setup" aria-labelledby="workbench-computer-title">
      <h2 id="workbench-computer-title">Desktop UIA &amp; Live View</h2>
      <p role="status" data-testid="desktop-live-mode">
        Mode: <strong>{liveMode}</strong> {nonCapturable ? "· Non-capturable window protection active" : ""}
      </p>
      <div style={{ display: "flex", gap: "8px", flexWrap: "wrap", justifyContent: "center", marginBottom: "10px" }}>
        <button type="button" onClick={handleObserve} disabled={observing}>
          {observing ? "Observing UIA..." : "Observe Desktop UIA"}
        </button>
        <button type="button" onClick={handleToggleTakeover}>
          {liveMode === "UserTakeover" ? "Hand back to Agent" : "Take over"}
        </button>
        <button type="button" onClick={handlePause}>
          Pause
        </button>
      </div>
      {snapshot && (
        <div style={{ textAlign: "left", width: "100%", maxHeight: "260px", overflowY: "auto", fontSize: "12px" }}>
          {snapshot.ok ? (
            <>
              <p>
                Active window: <strong>{snapshot.active_window_title || "(none)"}</strong> ({snapshot.element_count ?? 0} elements)
              </p>
              <ul>
                {(snapshot.elements ?? []).map((el, i) => (
                  <li key={i}>
                    <code>{el.role}</code> — {el.name || "(unnamed)"}
                  </li>
                ))}
              </ul>
            </>
          ) : (
            <p role="alert">{snapshot.error ?? "UIA observation failed."}</p>
          )}
        </div>
      )}
    </section>
  );
}

export function Wave8BrowserCdpBar({ currentUrl }: { currentUrl: string }) {
  const [port, setPort] = useState(9222);
  const [busy, setBusy] = useState(false);
  const [cdp, setCdp] = useState<Wave8CdpDiscoverResponse | null>(null);
  const [mode, setMode] = useState<"AgentDriving" | "UserTakeover" | "Paused">("AgentDriving");

  const handleDiscover = async () => {
    setBusy(true);
    try {
      const res = await wave8CdpDiscover(port, currentUrl || undefined);
      setCdp(res);
    } finally {
      setBusy(false);
    }
  };

  const handleTakeover = async () => {
    const next = mode === "UserTakeover" ? "AgentDriving" : "UserTakeover";
    const res = await wave8CuaTakeover(next);
    setMode(res.live_view_mode);
  };

  return (
    <div className="wave8-browser-cdp-bar" style={{ display: "flex", flexDirection: "column", gap: "6px", padding: "6px 8px", borderBottom: "1px solid rgba(128,128,128,0.2)", fontSize: "12px" }}>
      <div style={{ display: "flex", gap: "6px", alignItems: "center", flexWrap: "wrap" }}>
        <span>Direct CDP</span>
        <input
          type="number"
          aria-label="CDP DevTools port"
          value={port}
          onChange={(e) => setPort(Number(e.target.value) || 9222)}
          style={{ width: "76px" }}
        />
        <button type="button" onClick={handleDiscover} disabled={busy}>
          {busy ? "Scanning..." : "Discover CDP"}
        </button>
        <button type="button" onClick={handleTakeover}>
          {mode === "UserTakeover" ? "Hand back" : "Take over"}
        </button>
        <span data-testid="browser-cdp-mode">Mode: {mode}</span>
      </div>
      {cdp && (
        <div role="status" data-testid="browser-cdp-result">
          <span>
            SSRF check: <strong>{cdp.url_safe ? "Safe" : `Blocked (${cdp.url_error})`}</strong> · DevTools{" "}
            <strong>{cdp.devtools_reachable ? `${cdp.targets.length} target(s)` : "not reachable"}</strong>
          </span>
          {cdp.targets.length > 0 && (
            <ul style={{ margin: "4px 0 0 16px" }}>
              {cdp.targets.slice(0, 5).map((t) => (
                <li key={t.id}>
                  <strong>{t.title || t.target_type}</strong> — {t.url}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

export function Wave8KnowledgeBrainPane() {
  const [files, setFiles] = useState<Wave8BrainFile[]>([]);
  const [selectedName, setSelectedName] = useState("SOUL.md");
  const [draft, setDraft] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let active = true;
    wave8BrainGet()
      .then((res) => {
        if (!active) return;
        setFiles(res.files);
        const initial = res.files.find((f) => f.name === "SOUL.md") ?? res.files[0];
        if (initial) {
          setSelectedName(initial.name);
          setDraft(initial.content);
        }
      })
      .catch(() => {
        if (active) setStatusMsg("Could not load Knowledge Brain files.");
      });
    return () => { active = false; };
  }, []);

  const handleSelect = (name: string) => {
    setSelectedName(name);
    const found = files.find((f) => f.name === name);
    setDraft(found?.content ?? "");
    setStatusMsg(null);
  };

  const handleSave = async () => {
    setSaving(true);
    setStatusMsg(null);
    try {
      const res = await wave8BrainPut(selectedName, draft);
      setFiles((prev) =>
        prev.map((f) => (f.name === selectedName ? { ...f, content: draft, bytes: res.bytes } : f)),
      );
      setStatusMsg(
        res.redacted
          ? `Saved ${res.name} (${res.bytes} B · 6-layer redaction applied).`
          : `Saved ${res.name} (${res.bytes} B).`,
      );
    } catch {
      setStatusMsg("Failed to save Knowledge Brain file.");
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="workbench-tab-content workbench-brain-view" aria-label="Knowledge Brain" style={{ display: "flex", flexDirection: "column", height: "100%", padding: "8px", gap: "8px" }}>
      <div style={{ display: "flex", gap: "6px", flexWrap: "wrap", alignItems: "center" }}>
        {["SOUL.md", "USER.md", "MEMORY.md", "HEARTBEAT.md"].map((name) => (
          <button
            key={name}
            type="button"
            aria-pressed={selectedName === name}
            onClick={() => handleSelect(name)}
          >
            {name}
          </button>
        ))}
        <button type="button" onClick={handleSave} disabled={saving}>
          {saving ? "Saving..." : "Save"}
        </button>
      </div>
      {statusMsg && <p role="status">{statusMsg}</p>}
      <textarea
        aria-label={`Edit ${selectedName}`}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        style={{ flex: 1, minHeight: "220px", fontFamily: "monospace", fontSize: "12px", padding: "8px" }}
      />
    </section>
  );
}

export function Wave8ApprovalBubble({
  approvalId,
  summary,
  onApprove,
  onReject,
}: {
  approvalId: string | null;
  summary: string;
  onApprove: (id: string) => void;
  onReject: (id: string) => void;
}) {
  const spec = buildApprovalBubbleSpec(approvalId);
  if (!spec.visible || !spec.approvalId) return null;

  return (
    <aside
      role="alertdialog"
      aria-label="Action approval required"
      data-testid="wave8-approval-bubble"
      style={{
        position: "fixed",
        right: "16px",
        bottom: "16px",
        width: `${spec.width}px`,
        height: `${spec.height}px`,
        zIndex: 9999,
        padding: "12px",
        borderRadius: "10px",
        border: "1px solid rgba(128,128,128,0.35)",
        background: "var(--surface-elevated, #1e1e24)",
        color: "var(--text-primary, #f4f4f6)",
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
      }}
    >
      <div>
        <h3 style={{ margin: "0 0 6px 0", fontSize: "14px" }}>Approval Required</h3>
        <p style={{ margin: 0, fontSize: "12px" }}>{summary}</p>
      </div>
      <div style={{ display: "flex", gap: "8px", justifyContent: "flex-end" }}>
        <button type="button" onClick={() => onReject(spec.approvalId!)}>Deny</button>
        <button type="button" onClick={() => onApprove(spec.approvalId!)}>Approve</button>
      </div>
    </aside>
  );
}
