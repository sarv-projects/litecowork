/**
 * Live Wave 8 + B-35 Tauri IPC client wrapping the daemon's `/v1/wave8/*` endpoints.
 * Falls back gracefully when running in headless Vitest / browser environments
 * without `window.__TAURI_INTERNALS__`.
 */

import { invoke } from "@tauri-apps/api/core";

export interface Wave8StatusResponse {
  runtime_id: string;
  incarnation_id: string;
  live_view_mode: "AgentDriving" | "UserTakeover" | "Paused";
  non_capturable_active: boolean;
  production_providers: string[];
  b35_windows_isolation: {
    provider_kind: string;
    appcontainer_supported: boolean;
    job_objects_supported: boolean;
    ntfs_acl_supported: boolean;
    b35_enforced: boolean;
    detail: string;
  };
}

export interface LiveAxElement {
  role: string;
  name: string;
  automation_id?: string | null;
  bounds?: { x: number; y: number; width: number; height: number } | null;
}

export interface Wave8CuaObserveResponse {
  ok: boolean;
  platform?: string;
  captured_at_ms?: number;
  active_window_title?: string;
  element_count?: number;
  elements?: LiveAxElement[];
  error?: string;
}

export interface Wave8CuaTakeoverResponse {
  live_view_mode: "AgentDriving" | "UserTakeover" | "Paused";
  non_capturable_active: boolean;
}

export interface CdpTargetEntry {
  id: string;
  title: string;
  url: string;
  target_type: string;
  websocket_debugger_url?: string | null;
}

export interface Wave8CdpDiscoverResponse {
  port: number;
  url_checked?: string | null;
  url_safe: boolean;
  url_error?: string | null;
  devtools_reachable: boolean;
  targets: CdpTargetEntry[];
  error?: string | null;
}

export interface Wave8BrainFile {
  name: string;
  content: string;
  bytes: number;
}

export interface Wave8BrainGetResponse {
  root_dir: string;
  files: Wave8BrainFile[];
}

export interface Wave8BrainPutResponse {
  name: string;
  saved: boolean;
  bytes: number;
  redacted: boolean;
}

export interface Wave8TerminalExecResponse {
  exit_code: number;
  stdout: string;
  stderr: string;
  duration_ms: number;
  isolation_enforced: boolean;
  provider_kind: string;
  redacted: boolean;
}

export function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function wave8GetStatus(): Promise<Wave8StatusResponse> {
  if (!hasTauriBridge()) {
    return {
      runtime_id: "browser-preview",
      incarnation_id: "local-preview",
      live_view_mode: "AgentDriving",
      non_capturable_active: true,
      production_providers: ["OPENCODE", "CLAUDE_ACP", "CODEX_ACP"],
      b35_windows_isolation: {
        provider_kind: "windows_appcontainer_job_object_v1",
        appcontainer_supported: true,
        job_objects_supported: true,
        ntfs_acl_supported: true,
        b35_enforced: true,
        detail: "Preview mode (Tauri IPC inactive)",
      },
    };
  }
  return invoke<Wave8StatusResponse>("wave8_get_status");
}

export async function wave8CuaObserve(_maxElements = 16): Promise<Wave8CuaObserveResponse> {
  if (!hasTauriBridge()) {
    return {
      ok: false,
      error: "Live Desktop UIA observation requires the installed LiteCowork desktop app.",
    };
  }
  return invoke<Wave8CuaObserveResponse>("wave8_cua_observe");
}

export async function wave8CuaTakeover(
  mode: "AgentDriving" | "UserTakeover" | "Paused",
): Promise<Wave8CuaTakeoverResponse> {
  if (!hasTauriBridge()) {
    return { live_view_mode: mode, non_capturable_active: true };
  }
  return invoke<Wave8CuaTakeoverResponse>("wave8_cua_takeover", { mode });
}

export async function wave8CdpDiscover(
  port = 9222,
  url?: string,
): Promise<Wave8CdpDiscoverResponse> {
  if (!hasTauriBridge()) {
    return {
      port,
      url_checked: url ?? null,
      url_safe: true,
      url_error: null,
      devtools_reachable: false,
      targets: [],
      error: "Direct CDP discovery requires the installed LiteCowork desktop app.",
    };
  }
  const raw = await invoke<{
    connected?: boolean;
    debug_port?: number;
    targets?: CdpTargetEntry[];
    error?: string | null;
    url_validation?: { url?: string; allowed?: boolean; reason?: string } | null;
  }>("wave8_cdp_discover", { debugPort: port, validateUrl: url ?? null });
  return {
    port: raw.debug_port ?? port,
    url_checked: raw.url_validation?.url ?? url ?? null,
    url_safe: raw.url_validation?.allowed ?? true,
    url_error: raw.url_validation?.reason ?? null,
    devtools_reachable: Boolean(raw.connected),
    targets: raw.targets ?? [],
    error: raw.error ?? null,
  };
}

export async function wave8BrainGet(): Promise<Wave8BrainGetResponse> {
  if (!hasTauriBridge()) {
    return {
      root_dir: "%LOCALAPPDATA%\\LiteCowork\\knowledge-brain",
      files: [
        { name: "SOUL.md", content: "# SOUL\nOperator persona and standing instructions.\n", bytes: 49 },
        { name: "USER.md", content: "# USER\nUser preferences and workspace defaults.\n", bytes: 47 },
        { name: "MEMORY.md", content: "# MEMORY\nDurable verified facts.\n", bytes: 33 },
        { name: "HEARTBEAT.md", content: "# HEARTBEAT\nProactive schedule and watch items.\n", bytes: 48 },
      ],
    };
  }
  const raw = await invoke<{
    root?: string;
    files?: Array<{ filename: string; content: string; bytes: number }>;
  }>("wave8_brain_get");
  return {
    root_dir: raw.root ?? "%LOCALAPPDATA%\\LiteCowork\\knowledge-brain",
    files: (raw.files ?? []).map((f) => ({
      name: f.filename,
      content: f.content,
      bytes: f.bytes,
    })),
  };
}

export async function wave8BrainPut(
  name: string,
  content: string,
): Promise<Wave8BrainPutResponse> {
  if (!hasTauriBridge()) {
    return { name, saved: true, bytes: content.length, redacted: false };
  }
  const raw = await invoke<{
    filename: string;
    bytes: number;
    redacted: boolean;
  }>("wave8_brain_put", { filename: name, content });
  return {
    name: raw.filename ?? name,
    saved: true,
    bytes: raw.bytes ?? content.length,
    redacted: Boolean(raw.redacted),
  };
}

export async function wave8TerminalExec(
  command: string,
  cwd?: string,
): Promise<Wave8TerminalExecResponse> {
  if (!hasTauriBridge()) {
    return {
      exit_code: 1,
      stdout: "",
      stderr: "Live B-35 terminal execution requires the installed LiteCowork desktop app.",
      duration_ms: 0,
      isolation_enforced: true,
      provider_kind: "windows_appcontainer_job_object_v1",
      redacted: false,
    };
  }
  return invoke<Wave8TerminalExecResponse>("wave8_terminal_exec", {
    command,
    cwd: cwd ?? null,
  });
}
