import type { LocalUploadResume } from "../app-view-types";

export const UPLOAD_RESUME_KEY = "litecowork.resourceUploadResume.v1";

export function readUploadResumes(): Record<string, LocalUploadResume> {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(UPLOAD_RESUME_KEY) ?? "{}");
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed as Record<string, LocalUploadResume> : {};
  } catch {
    return {};
  }
}

export function writeUploadResume(key: string, resume: LocalUploadResume | null): boolean {
  try {
    const records = readUploadResumes();
    if (resume) records[key] = resume;
    else delete records[key];
    localStorage.setItem(UPLOAD_RESUME_KEY, JSON.stringify(records));
    return true;
  } catch {
    // Do not start the next transfer/commit request without its retry identity saved.
    // Clearing after a confirmed commit is best-effort because replay remains safe.
    if (resume) {
      throw new Error("Could not persist resource upload recovery metadata; the next upload request was not sent.");
    }
    return false;
  }
}

export function fileResumeKey(workspaceId: string, file: File): string {
  const relative = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name;
  return JSON.stringify([workspaceId, relative, file.size, file.lastModified]);
}

export async function digestHex(bytes: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
  }
  return btoa(binary);
}

export function getWorkbenchContainerWidth(): number {
  const measured = typeof document !== "undefined"
    ? document.querySelector<HTMLElement>(".workspace-shell")?.clientWidth
      ?? document.getElementById("main-content")?.clientWidth
      ?? 0
    : 0;
  if (measured > 0) return measured;
  return typeof window !== "undefined" ? Math.max(420, window.innerWidth - 250) : 1280;
}
