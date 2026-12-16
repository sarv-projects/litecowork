import { useRef, useState } from "react";
import {
  buildNormalizedExportBundle,
  parseMigrationInput,
  type MigrationPreview,
} from "./migration-importer";

function formatPreviewBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function MigrationImporterPanel() {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [pasteText, setPasteText] = useState("");
  const [pasteFileName, setPasteFileName] = useState("pasted-export.md");
  const [preview, setPreview] = useState<MigrationPreview | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  const handleFileSelected = async (file: File | null) => {
    if (!file) return;
    try {
      const content = await file.text();
      const parsed = parseMigrationInput(content, file.name);
      setPreview(parsed);
      setStatusMessage(
        parsed.itemCount > 0
          ? `Parsed ${parsed.itemCount} ${parsed.itemCount === 1 ? "item" : "items"} locally from ${file.name}.`
          : `Inspected ${file.name} locally with 0 importable items.`,
      );
    } catch {
      setStatusMessage(`Could not read ${file.name} locally.`);
    }
  };

  const handleParsePasted = () => {
    const parsed = parseMigrationInput(pasteText, pasteFileName.trim() || "pasted-export.txt");
    setPreview(parsed);
    setStatusMessage(
      parsed.itemCount > 0
        ? `Parsed ${parsed.itemCount} ${parsed.itemCount === 1 ? "item" : "items"} locally from pasted input.`
        : "Inspected pasted input locally with 0 importable items.",
    );
  };

  const handleDownloadBundle = () => {
    if (!preview) return;
    const bundle = buildNormalizedExportBundle(preview);
    const json = JSON.stringify(bundle, null, 2);
    const blob = new Blob([json], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `litecowork-migration-preview-${preview.sourceFormat}.json`;
    document.body.appendChild(anchor);
    anchor.click();
    document.body.removeChild(anchor);
    URL.revokeObjectURL(url);
    setStatusMessage("Downloaded sample excerpts locally. Keep the original export for migration.");
  };

  const handleClear = () => {
    setPasteText("");
    setPreview(null);
    setStatusMessage(null);
    if (fileInputRef.current) fileInputRef.current.value = "";
  };

  const normalizedJson = preview ? JSON.stringify(buildNormalizedExportBundle(preview), null, 2) : null;

  return (
    <>
      <header className="settings-header">
        <h1 className="settings-title">Privacy-First Migration Importer</h1>
        <p className="settings-description">
          Inspect ChatGPT, Claude, and OpenClaw / Markdown exports directly on this device. Local client-side preview with zero cloud upload — files never leave your computer.
        </p>
      </header>

      <section className="settings-card" aria-labelledby="migration-importer-heading">
        <div className="settings-card-header">
          <div>
            <h2 id="migration-importer-heading" className="settings-card-title">Local Export Preview</h2>
            <p className="settings-card-subtitle">
              Supports ChatGPT <code>conversations.json</code>, Claude <code>conversations.json</code> / <code>memories.json</code>, and OpenClaw / Markdown files (<code>SOUL.md</code>, <code>MEMORY.md</code>, <code>.md</code>, <code>.txt</code>).
            </p>
          </div>
          <span className="settings-badge success">Local only · Zero cloud upload</span>
        </div>

        <div className="settings-row">
          <div className="settings-row-info">
            <label htmlFor="migration-file-input" className="settings-row-label">Select export file</label>
            <span className="settings-row-desc">Parsed strictly in browser memory. Nothing is sent over the network.</span>
          </div>
          <div className="settings-row-action">
            <input
              ref={fileInputRef}
              id="migration-file-input"
              type="file"
              accept=".json,.md,.txt,application/json,text/markdown,text/plain"
              className="settings-select"
              onChange={event => void handleFileSelected(event.target.files?.[0] ?? null)}
            />
          </div>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
            <label htmlFor="migration-paste-input" className="settings-row-label">Or paste export content</label>
            <input
              type="text"
              aria-label="Export filename hint"
              className="settings-select"
              style={{ width: "220px" }}
              value={pasteFileName}
              onChange={event => setPasteFileName(event.target.value)}
              placeholder="SOUL.md or conversations.json"
            />
          </div>
          <textarea
            id="migration-paste-input"
            rows={5}
            className="settings-select"
            style={{ width: "100%", fontFamily: "inherit", resize: "vertical" }}
            value={pasteText}
            onChange={event => setPasteText(event.target.value)}
            placeholder="Paste ChatGPT/Claude JSON or OpenClaw Markdown (# Headings) to preview locally…"
          />
          <div style={{ display: "flex", gap: "8px", justifyContent: "flex-end" }}>
            <button
              type="button"
              className="settings-btn"
              onClick={handleClear}
              disabled={!pasteText && !preview}
            >
              Clear
            </button>
            <button
              type="button"
              className="settings-btn primary"
              onClick={handleParsePasted}
              disabled={!pasteText.trim()}
            >
              Preview pasted export
            </button>
          </div>
        </div>

        {statusMessage && (
          <p role="status" className="settings-badge">
            {statusMessage}
          </p>
        )}
      </section>

      {preview && (
        <section className="settings-card" aria-labelledby="migration-preview-heading">
          <div className="settings-card-header">
            <div>
              <h2 id="migration-preview-heading" className="settings-card-title">Detected Preview</h2>
              <p className="settings-card-subtitle">
                {preview.fileName} · Parsed locally at {new Date(preview.parsedAt).toLocaleTimeString()}
              </p>
            </div>
            <button
              type="button"
              className="settings-btn primary"
              onClick={handleDownloadBundle}
              disabled={preview.itemCount === 0}
            >
              Download sample JSON
            </button>
          </div>

          <p className="settings-card-subtitle">
            This download contains excerpts from {preview.samples.length.toLocaleString()} of {preview.itemCount.toLocaleString()} items.
            Keep your original export for a full transfer.
          </p>
          <dl className="settings-details-grid">
            <div>
              <dt>Detected Format</dt>
              <dd>{preview.sourceLabel}</dd>
            </div>
            <div>
              <dt>Items Found</dt>
              <dd>{preview.itemCount.toLocaleString()}</dd>
            </div>
            <div>
              <dt>Estimated Size</dt>
              <dd>{formatPreviewBytes(preview.estimatedBytes)}</dd>
            </div>
            <div>
              <dt>Privacy Mode</dt>
              <dd>Local client-side only</dd>
            </div>
          </dl>

          {preview.warnings.length > 0 && (
            <div role="status" style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
              <strong style={{ fontSize: "12.5px", color: "#b45309" }}>Warnings</strong>
              <ul style={{ margin: 0, paddingLeft: "18px", fontSize: "12.5px", color: "#6b7280" }}>
                {preview.warnings.map((warning, index) => (
                  <li key={index}>{warning}</li>
                ))}
              </ul>
            </div>
          )}

          {preview.samples.length > 0 && (
            <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
              <strong style={{ fontSize: "13px" }}>
                Sample items ({Math.min(preview.samples.length, 5)} of {preview.itemCount})
              </strong>
              <ul style={{ listStyle: "none", margin: 0, padding: 0, display: "flex", flexDirection: "column", gap: "8px" }}>
                {preview.samples.slice(0, 5).map((sample, index) => (
                  <li
                    key={`${sample.title}-${index}`}
                    style={{
                      border: "1px solid var(--color-border, #e5e7eb)",
                      borderRadius: "8px",
                      padding: "10px 12px",
                      display: "flex",
                      flexDirection: "column",
                      gap: "4px",
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", gap: "8px", fontSize: "13px" }}>
                      <strong>{sample.title}</strong>
                      <small style={{ color: "#6b7280" }}>
                        {sample.date ? new Date(sample.date).toLocaleDateString() : "No date"}
                        {typeof sample.messageCount === "number" ? ` · ${sample.messageCount} msgs` : ""}
                      </small>
                    </div>
                    <p style={{ margin: 0, fontSize: "12px", color: "#4b5563", lineHeight: 1.4 }}>
                      {sample.excerpt}
                    </p>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {normalizedJson && preview.itemCount > 0 && (
            <details>
              <summary style={{ cursor: "pointer", fontSize: "12.5px", color: "#4b5563" }}>
                Inspect sample JSON
              </summary>
              <pre
                style={{
                  marginTop: "8px",
                  maxHeight: "240px",
                  overflow: "auto",
                  padding: "10px",
                  borderRadius: "8px",
                  background: "var(--lc-neutral-50, #f8fafc)",
                  fontSize: "11.5px",
                }}
              >
                {normalizedJson}
              </pre>
            </details>
          )}
        </section>
      )}
    </>
  );
}
