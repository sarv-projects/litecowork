import { useEffect, useRef, useState, type FormEvent } from "react";
import { ArtifactApiError, type Artifact, type ArtifactApi, type PinnedResourceRef } from "./artifact-api";
import { ArtifactWorkbench } from "./ArtifactWorkbench";

type Props = {
  api: ArtifactApi;
  workspaceId: string;
  initialArtifactId?: string | null;
  initialLibraryStatus?: Artifact["library_status"] | null;
  onDismissInitialArtifact?: () => void;
  onOpenSource?: (ref: PinnedResourceRef) => void;
};

/** Integration entry point: lists real committed Artifacts, then opens exact versions. */
export function ArtifactLibrary({ api, workspaceId, initialArtifactId = null, initialLibraryStatus = null, onDismissInitialArtifact, onOpenSource }: Props) {
  const [status, setStatus] = useState<Artifact["library_status"]>(initialLibraryStatus ?? "SAVED");
  const [refresh, setRefresh] = useState(0);
  const [items, setItems] = useState<Artifact[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(initialArtifactId);
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [showCreate, setShowCreate] = useState(false);
  const [draftName, setDraftName] = useState("");
  const [draftContent, setDraftContent] = useState("");
  const [createFailure, setCreateFailure] = useState<string | null>(null);
  const controllerRef = useRef<AbortController | null>(null);
  const createRequestRef = useRef<{ fingerprint: string; requestId: string } | null>(null);

  useEffect(() => {
    if (initialArtifactId && initialLibraryStatus) setStatus(initialLibraryStatus);
  }, [initialArtifactId, initialLibraryStatus]);

  useEffect(() => {
    const controller = new AbortController(); controllerRef.current = controller;
    setItems([]); setCursor(null); setSelectedId(initialArtifactStatusMatches(status, initialLibraryStatus) ? initialArtifactId : null); setFailure(null); setLoading(true);
    void api.list({ libraryStatus: status }, controller.signal).then(page => {
      if (controller.signal.aborted) return;
      if (page.items.some(item => item.workspace_id !== workspaceId)) throw new Error("Artifact page belongs to another Workspace.");
      setItems(page.items); setCursor(page.next_cursor);
    }).catch(error => {
      if (!controller.signal.aborted) setFailure(error instanceof Error ? error.message : "Artifact Library is unavailable.");
    }).finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => { controller.abort(); controllerRef.current?.abort(); };
  }, [api, initialArtifactId, initialLibraryStatus, workspaceId, status, refresh]);

  useEffect(() => {
    if (!initialArtifactId) return;
    if (initialLibraryStatus && status !== initialLibraryStatus) {
      setSelectedId(null);
      return;
    }
    setSelectedId(initialArtifactId);
    document.getElementById("finished-artifacts-heading")?.scrollIntoView({
      block: "start",
      behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth",
    });
  }, [initialArtifactId, initialLibraryStatus, status]);

  async function loadMore() {
    if (!cursor || loading) return;
    const controller = new AbortController(); controllerRef.current = controller;
    setLoading(true); setFailure(null);
    try {
      const page = await api.list({ libraryStatus: status, cursor }, controller.signal);
      if (controller.signal.aborted) return;
      if (page.items.some(item => item.workspace_id !== workspaceId)) throw new Error("Artifact page belongs to another Workspace.");
      setItems(current => {
        const ids = new Set(current.map(item => item.artifact_id));
        return [...current, ...page.items.filter(item => !ids.has(item.artifact_id))];
      });
      setCursor(page.next_cursor);
    } catch (error) {
      if (!controller.signal.aborted) { setItems([]); setSelectedId(null); setFailure(error instanceof Error ? error.message : "Artifact Library is unavailable."); }
    } finally { if (!controller.signal.aborted) setLoading(false); }
  }

  async function createMarkdown(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const displayName = draftName.trim();
    if (!displayName || creating) return;
    const fingerprint = JSON.stringify({ workspaceId, displayName, mediaType: "text/markdown", content: draftContent });
    if (createRequestRef.current?.fingerprint !== fingerprint) {
      createRequestRef.current = { fingerprint, requestId: crypto.randomUUID() };
    }
    setCreating(true);
    setCreateFailure(null);
    try {
      const receipt = await api.create({
        kind: "DOCUMENT",
        display_name: displayName,
        media_type: "text/markdown",
        content: draftContent,
      }, createRequestRef.current.requestId);
      if (receipt.artifact.workspace_id !== workspaceId || receipt.artifact.current_version !== 1) {
        throw new Error("Artifact create receipt does not match this Workspace.");
      }
      createRequestRef.current = null;
      setShowCreate(false);
      setDraftName("");
      setDraftContent("");
      setStatus("TRANSIENT");
      setSelectedId(receipt.artifact.artifact_id);
      setRefresh(value => value + 1);
    } catch (error) {
      if (error instanceof ArtifactApiError && error.status >= 400 && error.status < 500 && error.status !== 409) {
        createRequestRef.current = null;
      }
      setCreateFailure(error instanceof Error ? error.message : "Artifact creation could not be confirmed. Retry to check the saved result.");
    } finally {
      setCreating(false);
    }
  }

  return <section aria-label="Artifact Library">
    <div className="artifact-workbench-actions">
      <label>Artifacts <select value={status} onChange={event => setStatus(event.target.value as Artifact["library_status"])}>
        <option value="SAVED">Saved</option><option value="TRANSIENT">Task outputs</option><option value="ARCHIVED">Archived</option>
      </select></label>
      <button type="button" onClick={() => setRefresh(value => value + 1)}>Refresh artifacts</button>
      <button type="button" onClick={() => { setShowCreate(value => !value); setCreateFailure(null); }}>New Markdown document</button>
    </div>
    {showCreate && <form aria-label="New Markdown document" onSubmit={event => void createMarkdown(event)}>
      <label>Document name <input required maxLength={240} disabled={creating || createRequestRef.current !== null} value={draftName} onChange={event => setDraftName(event.target.value)} /></label>
      <label>Markdown content <textarea disabled={creating || createRequestRef.current !== null} value={draftContent} onChange={event => setDraftContent(event.target.value)} /></label>
      {createFailure && <p role="alert">{createFailure}</p>}
      <button type="submit" disabled={creating || !draftName.trim()}>{creating ? "Creating…" : "Create document"}</button>
      {createRequestRef.current === null && <button type="button" disabled={creating} onClick={() => setShowCreate(false)}>Cancel</button>}
    </form>}
    {loading && <p role="status">Loading committed Artifacts…</p>}
    {failure && <p role="alert">{failure}</p>}
    {!loading && !failure && items.length === 0 && <p>No {status === "SAVED" ? "saved" : status === "ARCHIVED" ? "archived" : "transient"} Artifacts in this Workspace.</p>}
    <ul>{items.map(item => <li key={item.artifact_id}><button type="button" onClick={() => setSelectedId(item.artifact_id)}>{item.display_name} · version {item.current_version}</button></li>)}</ul>
    {cursor && <button type="button" disabled={loading} onClick={() => void loadMore()}>Load older Artifacts</button>}
    {selectedId && <ArtifactWorkbench key={`${workspaceId}:${selectedId}`} api={api} workspaceId={workspaceId} artifactId={selectedId} onClose={() => { setSelectedId(null); if (selectedId === initialArtifactId) onDismissInitialArtifact?.(); }} onOpenSource={onOpenSource}
      onLibraryChanged={committed => setItems(current => current.flatMap(item => item.artifact_id !== committed.artifact_id ? [item] : committed.library_status === status ? [committed] : []))} />}
  </section>;
}

function initialArtifactStatusMatches(status: Artifact["library_status"], initial: Artifact["library_status"] | null): boolean {
  return initial === null || status === initial;
}
