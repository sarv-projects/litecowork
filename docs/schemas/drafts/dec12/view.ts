// Standalone design fixture. No desktop bridge or network.
export type Phase = "idle" | "loading" | "ready" | "submitting" | "reconciling" | "blocked" | "failed";
export type View = { phase: Phase; scope: string; generation: number; version: number };
export type Signal = {
  kind: "load" | "submit" | "rejected" | "accepted" | "timeout" | "projection" | "denied" | "error";
  scope: string; generation: number; version: number;
};
export function reduce(s: View, e: Signal): View {
  if (s.scope !== e.scope) return s;
  if (e.kind === "load" || e.kind === "submit") {
    if (e.generation <= s.generation || s.phase === "submitting") return s;
    if (e.kind === "submit" && (s.phase !== "ready" || s.version !== e.version)) return s;
    if (s.phase === "reconciling") return s;
    return {...s, generation:e.generation, phase:e.kind === "load" ? "loading" : "submitting"};
  }
  if (e.generation !== s.generation) return s;
  if (e.kind === "denied") return {...s, phase:"blocked", version:0};
  if (s.phase === "blocked") return s;
  if (e.kind === "rejected" && (s.phase === "submitting" || s.phase === "reconciling"))
    return {...s,phase:"failed"};
  if (e.kind === "projection") {
    if (e.version < s.version || s.phase === "submitting" ||
        (s.phase === "reconciling" && e.version <= s.version)) return s;
    return {...s, phase:"ready", version:e.version};
  }
  if (s.phase === "submitting") return {...s, phase:"reconciling"};
  if (s.phase === "loading" && (e.kind === "timeout" || e.kind === "error"))
    return {...s, phase:"failed"};
  return s;
}
