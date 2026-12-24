import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { PinnedResourceRef } from "../artifacts/artifact-api";
import { resourceRefKey } from "../tasks/task-view-types";
import {
  isSensitiveOrGenerated,
  resourceDisplayName,
  resourceFolderRelativePath,
  validateResourceFileSelection,
} from "../resources/resource-intake";
import {
  matchesResourceUploadIdentity,
  prepareResourceUploadCommitRequestId,
  receivedUploadRangesMatchFile,
  resumableResourceUploadSession,
  type ResourceUploadIdentity,
} from "../resources/resource-upload-resume.ts";
import { formatBytes } from "../library/library-format";
import {
  validateResourceSourceHighlights,
  type SourceHighlightResult,
} from "../resources/source-span-highlights";
import type {
  ContextDocumentCreateMetadata,
  LocalUploadResume,
  PreviewSearchPin,
  ResourcePageView,
  ResourceSearchPreviewView,
  ResourceUploadResumeForget,
  ResourceUploadView,
  ResourceView,
} from "../app-view-types";
import {
  bytesToBase64,
  digestHex,
  fileResumeKey,
  readUploadResumes,
  writeUploadResume,
} from "./upload-resume-helpers";

export interface UseResourceImporterParams {
  selectedWorkspaceId: string;
  selectedWorkspaceIdRef: MutableRefObject<string>;
  workspaceSelectionEpoch: MutableRefObject<number>;
  resources: ResourceView[];
  setResources: Dispatch<SetStateAction<ResourceView[]>>;
  resourceNameCache: Record<string, string>;
  resourceNextCursor: string | null;
  setResourceNextCursor: Dispatch<SetStateAction<string | null>>;
  resourcePageBusy: boolean;
  setResourcePageBusy: Dispatch<SetStateAction<boolean>>;
  resourceBusy: boolean;
  setResourceBusy: Dispatch<SetStateAction<boolean>>;
  resourcePauseRequested: MutableRefObject<boolean>;
  setResourcePausePending: Dispatch<SetStateAction<boolean>>;
  setResourceMessage: Dispatch<SetStateAction<string | null>>;
  resourceUploadResumeForget: ResourceUploadResumeForget | null;
  setResourceUploadResumeForget: Dispatch<SetStateAction<ResourceUploadResumeForget | null>>;
  resourceListGeneration: MutableRefObject<number>;
  previewGeneration: MutableRefObject<number>;
  setPreviewResourceId: Dispatch<SetStateAction<string | null>>;
  setPreviewResourceRevisionId: Dispatch<SetStateAction<string | null>>;
  setPreviewResourceName: Dispatch<SetStateAction<string | null>>;
  setResourcePreview: Dispatch<SetStateAction<string | null>>;
  setResourcePreviewHighlights: Dispatch<SetStateAction<SourceHighlightResult | null>>;
  setPreviewError: Dispatch<SetStateAction<string | null>>;
}

export function useResourceImporter(params: UseResourceImporterParams) {
  const {
    selectedWorkspaceId,
    selectedWorkspaceIdRef,
    workspaceSelectionEpoch,
    resources,
    setResources,
    resourceNameCache,
    resourceNextCursor,
    setResourceNextCursor,
    resourcePageBusy,
    setResourcePageBusy,
    resourceBusy,
    setResourceBusy,
    resourcePauseRequested,
    setResourcePausePending,
    setResourceMessage,
    resourceUploadResumeForget,
    setResourceUploadResumeForget,
    resourceListGeneration,
    previewGeneration,
    setPreviewResourceId,
    setPreviewResourceRevisionId,
    setPreviewResourceName,
    setResourcePreview,
    setResourcePreviewHighlights,
    setPreviewError,
  } = params;

  const importFiles = async (files: FileList | File[] | null, contextDocument: ContextDocumentCreateMetadata | null = null) => {
    const workspaceId = selectedWorkspaceIdRef.current;
    if (!files || !workspaceId) return;
    const selectionEpoch = workspaceSelectionEpoch.current;
    const isCurrentImport = () => selectedWorkspaceIdRef.current === workspaceId
      && workspaceSelectionEpoch.current === selectionEpoch;
    const requested = Array.from(files);
    const selected = requested.filter((file) => !isSensitiveOrGenerated(file));
    const skipped = requested.length - selected.length;
    if (selected.length === 0) {
      setResourceMessage(skipped > 0 ? "Selection contained only excluded secret or generated files." : "No files selected.");
      return;
    }
    const selectionError = validateResourceFileSelection(selected);
    if (selectionError) {
      setResourceMessage(selectionError);
      return;
    }
    setResourceBusy(true);
    resourcePauseRequested.current = false;
    setResourcePausePending(false);
    setResourceMessage(null);
    setResourceUploadResumeForget(null);
    let importedCount = 0;
    let recoveredCommitCount = 0;
    let activeFileName = "";
    let pausedFileName: string | null = null;
    let resumeRequiresForget = false;
    try {
      for (const [index, file] of selected.entries()) {
        const displayName = resourceDisplayName(file);
        activeFileName = displayName;
        if (resourcePauseRequested.current) {
          pausedFileName = displayName;
          break;
        }
        const folderRelativePath = resourceFolderRelativePath(file);
        if (displayName.length > 240) throw new Error("A selected file path is too long to save.");
        const mediaType = file.type || "application/octet-stream";
        const baseResumeKey = fileResumeKey(workspaceId, file);
        const resumeKey = contextDocument ? JSON.stringify([baseResumeKey, contextDocument]) : baseResumeKey;
        const saved = readUploadResumes()[resumeKey];
        let resume: LocalUploadResume = saved && saved.workspaceId === workspaceId && saved.displayName === displayName && (saved.folderRelativePath ?? null) === folderRelativePath && saved.mediaType === mediaType && saved.sizeBytes === file.size && saved.lastModified === file.lastModified
          ? saved
          : {
              workspaceId,
              fileKey: resumeKey,
              displayName,
              folderRelativePath,
              mediaType,
              sizeBytes: file.size,
              lastModified: file.lastModified,
              createRequestId: crypto.randomUUID(),
            };
        if (isCurrentImport()) setResourceMessage(`Checking “${displayName}” (${formatBytes(file.size)}) before starting or resuming its upload…`);
        const expectedDigest = `sha256:${await digestHex(await file.arrayBuffer())}`;
        if (resourcePauseRequested.current) {
          pausedFileName = displayName;
          break;
        }
        let session: ResourceUploadView | null = null;
        if (resume.uploadId) {
          try {
            const status: unknown = await invoke<unknown>("get_resource_upload", { workspaceId, uploadId: resume.uploadId });
            if (!status || typeof status !== "object" || Array.isArray(status)) {
              throw new Error("Saved upload progress response was invalid.");
            }
            session = status as ResourceUploadView;
          } catch {
            throw new Error("Saved upload progress could not be verified. Recovery details were kept, and no replacement upload session was started. Retry the same unchanged file when the local Runtime is available.");
          }
        }
        if (resourcePauseRequested.current) {
          pausedFileName = displayName;
          break;
        }
        if (session && (session.workspaceId !== workspaceId || session.uploadId !== resume.uploadId)) {
          throw new Error("Saved upload progress did not match this Workspace and upload. Recovery details were kept, and no replacement upload session was started.");
        }
        const expectedUploadIdentity: ResourceUploadIdentity = {
          workspaceId,
          displayName,
          mediaType,
          folderRelativePath,
          sizeBytes: file.size,
          contextDocument,
        };
        if (session && !["OPEN", "CONTENT_RECEIVED", "COMMITTED", "FAILED", "EXPIRED"].includes(session.state)) {
          throw new Error("The saved upload returned an unsupported status. Recovery details were kept, and no replacement upload session was started.");
        }
        if (session && (session.state === "FAILED" || session.state === "EXPIRED")) {
          resumeRequiresForget = true;
          if (isCurrentImport()) setResourceUploadResumeForget({
            workspaceId,
            resumeKey,
            uploadId: session.uploadId,
            displayName,
            terminalState: session.state,
          });
          throw new Error(`This upload is ${session.state}. No replacement session was started. Review the Library, then use “Forget upload resume details” if you want to start another upload.`);
        }
        if (session && (session.state === "OPEN" || session.state === "CONTENT_RECEIVED")) {
          const expiresAt = Date.parse(session.expiresAt);
          if (!Number.isFinite(expiresAt)) {
            throw new Error("The saved upload has an invalid expiry. Recovery details were kept, and no replacement upload session was started.");
          }
          if (expiresAt <= Date.now()) {
            resumeRequiresForget = true;
            if (isCurrentImport()) setResourceUploadResumeForget({
              workspaceId,
              resumeKey,
              uploadId: session.uploadId,
              displayName,
              terminalState: "EXPIRED",
            });
            throw new Error("This upload has expired. No replacement session was started. Review the Library, then use “Forget upload resume details” if you want to start another upload.");
          }
        }
        const sessionIdentityMatches = Boolean(
          session && matchesResourceUploadIdentity(session, expectedUploadIdentity),
        );
        const sessionMatches = Boolean(
          session
          && resumableResourceUploadSession(
            session,
            expectedUploadIdentity,
            expectedDigest,
            Date.now(),
          ),
        );
        if (session?.state === "COMMITTED") {
          if (sessionIdentityMatches && session.expectedDigest === null) {
            const recordedResource = session.committedResourceId ? ` Recorded Resource ID: ${session.committedResourceId}.` : " Its Resource mapping is unavailable.";
            throw new Error(`An older upload is already committed, but its stored digest cannot verify these selected bytes.${recordedResource} Review the Library before uploading again.`);
          }
          const committedIdentityMatches = sessionIdentityMatches
            && session.expectedDigest === expectedDigest;
          if (committedIdentityMatches) {
            if (resourcePauseRequested.current) {
              pausedFileName = displayName;
              break;
            }
            if (!session.committedResourceId) {
              throw new Error("This upload is marked committed, but its Resource mapping is unavailable. No duplicate upload was started; review the Workspace before retrying.");
            }
            const commitRequestId = prepareResourceUploadCommitRequestId(
              resume,
              (nextResume) => writeUploadResume(resumeKey, nextResume),
              () => crypto.randomUUID(),
            );
            const recovered = await invoke<ResourceView>("commit_resource_upload", {
              workspaceId,
              uploadId: session.uploadId,
              requestId: commitRequestId,
            });
            if (recovered.resourceId !== session.committedResourceId) {
              throw new Error("The recovered commit does not match the Resource recorded by the upload session.");
            }
            if (isCurrentImport()) {
              setResources((current) => [recovered, ...current.filter((item) => item.resourceId !== recovered.resourceId)]);
            }
            writeUploadResume(resumeKey, null);
            recoveredCommitCount += 1;
            continue;
          }
        }
        let canResume = Boolean(sessionMatches);
        if (session && canResume) {
          canResume = await receivedUploadRangesMatchFile(file, session);
        }
        if (!canResume) {
          if (resourcePauseRequested.current) {
            pausedFileName = displayName;
            break;
          }
          const createRequestId = resume.uploadId ? crypto.randomUUID() : resume.createRequestId;
          resume = {
            workspaceId,
            fileKey: resumeKey,
            displayName,
            folderRelativePath,
            mediaType,
            sizeBytes: file.size,
            lastModified: file.lastModified,
            createRequestId,
          };
          writeUploadResume(resumeKey, resume);
          session = await invoke<ResourceUploadView>("create_resource_upload", {
            workspaceId,
            displayName,
            mediaType,
            sizeBytes: file.size,
            expectedDigest,
            folderRelativePath,
            contextDocument,
            requestId: resume.createRequestId,
          });
          resume.uploadId = session.uploadId;
          resume.commitRequestId = crypto.randomUUID();
          writeUploadResume(resumeKey, resume);
        } else if (session) {
          resume.uploadId = session.uploadId;
          resume.commitRequestId ||= crypto.randomUUID();
          resume.chunkRequestIds ||= {};
          writeUploadResume(resumeKey, resume);
        }
        if (!session) throw new Error("Upload session could not be created.");
        const uploaded = session.receivedRanges.reduce((sum, range) => sum + range.endOffsetInclusive - range.startOffset + 1, 0);
        if (isCurrentImport()) setResourceMessage(`Adding file ${index + 1} of ${selected.length}: ${displayName} · ${formatBytes(uploaded)} of ${formatBytes(file.size)} uploaded`);
        const receivedIndexes = new Set(session.receivedRanges.map((range) => Math.floor(range.startOffset / session!.chunkSizeBytes)));
        const chunkSize = session.chunkSizeBytes;
        for (let offset = 0, chunkIndex = 0; offset < file.size; offset += chunkSize, chunkIndex += 1) {
          if (resourcePauseRequested.current) {
            pausedFileName = displayName;
            break;
          }
          const endExclusive = Math.min(offset + chunkSize, file.size);
          if (receivedIndexes.has(chunkIndex)) continue;
          const chunk = new Uint8Array(await file.slice(offset, endExclusive).arrayBuffer());
          const sha256 = await digestHex(chunk.buffer as ArrayBuffer);
          if (resourcePauseRequested.current) {
            pausedFileName = displayName;
            break;
          }
          resume.chunkRequestIds ||= {};
          resume.chunkRequestIds[String(chunkIndex)] ||= crypto.randomUUID();
          writeUploadResume(resumeKey, resume);
          await invoke("upload_resource_chunk", {
            workspaceId,
            uploadId: session.uploadId,
            chunkIndex,
            contentRange: `bytes ${offset}-${endExclusive - 1}/${file.size}`,
            chunkSha256: sha256,
            contentBase64: bytesToBase64(chunk),
            requestId: resume.chunkRequestIds[String(chunkIndex)],
          });
          if (isCurrentImport()) setResourceMessage(`Adding file ${index + 1} of ${selected.length}: ${displayName} · ${formatBytes(endExclusive)} of ${formatBytes(file.size)} uploaded`);
          if (resourcePauseRequested.current) {
            pausedFileName = displayName;
            break;
          }
        }
        if (pausedFileName) break;
        if (resourcePauseRequested.current) {
          pausedFileName = displayName;
          break;
        }
        const commitRequestId = prepareResourceUploadCommitRequestId(
          resume,
          (nextResume) => writeUploadResume(resumeKey, nextResume),
          () => crypto.randomUUID(),
        );
        const imported = await invoke<ResourceView>("commit_resource_upload", {
          workspaceId,
          uploadId: session.uploadId,
          requestId: commitRequestId,
        });
        if (isCurrentImport()) {
          setResources((current) => [imported, ...current.filter((item) => item.resourceId !== imported.resourceId)]);
        }
        writeUploadResume(resumeKey, null);
        importedCount += 1;
      }
      const completed = importedCount + recoveredCommitCount;
      if (pausedFileName) {
        const completedSummary = completed > 0 ? `${completed} ${completed === 1 ? "file was" : "files were"} saved. ` : "";
        if (isCurrentImport()) setResourceMessage(`${completedSummary}Upload paused before finishing “${pausedFileName}”. Any accepted chunks remain resumable until their session expires. Choose the same unchanged file again to continue.${skipped > 0 ? ` Excluded ${skipped} likely secret or generated ${skipped === 1 ? "file" : "files"}.` : ""}`);
      } else {
        if (isCurrentImport()) setResourceMessage(`${completed} ${completed === 1 ? "file" : "files"} added to this Workspace.${recoveredCommitCount > 0 ? ` Recovered ${recoveredCommitCount} earlier commit${recoveredCommitCount === 1 ? "" : "s"}.` : ""}${skipped > 0 ? ` Excluded ${skipped} likely secret or generated ${skipped === 1 ? "file" : "files"}.` : ""}`);
      }
    } catch (error) {
      const detail = typeof error === "string" ? error : error instanceof Error ? error.message : "Resource intake failed.";
      const completedCount = importedCount + recoveredCommitCount;
      const completedNoun = completedCount === 1 ? "file was" : "files were";
      const completedSummary = completedCount > 0
        ? `${completedCount} of ${selected.length} selected ${completedNoun} saved before import stopped${recoveredCommitCount > 0 ? ` (including ${recoveredCommitCount} earlier committed upload${recoveredCommitCount === 1 ? "" : "s"} recovered)` : ""}. `
        : "No selected files were confirmed saved. ";
      const resumeHint = activeFileName
        ? resumeRequiresForget
          ? " The saved upload identity remains until you explicitly forget it."
          : ` If an upload session was already created for “${activeFileName}”, choose the same unchanged file again to resume it while the session remains valid.`
        : "";
      const excludedSummary = skipped > 0 ? ` ${skipped} likely secret or generated ${skipped === 1 ? "file was" : "files were"} excluded.` : "";
      if (isCurrentImport()) setResourceMessage(`${completedSummary}${detail}${resumeHint}${excludedSummary}`);
    } finally {
      resourcePauseRequested.current = false;
      setResourcePausePending(false);
      setResourceBusy(false);
    }
  };

  const pauseResourceImport = () => {
    if (!resourceBusy || resourcePauseRequested.current) return;
    resourcePauseRequested.current = true;
    setResourcePausePending(true);
    setResourceMessage("Pause requested. Any in-flight request will finish; no later upload request or file will start.");
  };

  const forgetResourceUploadResume = () => {
    const pending = resourceUploadResumeForget;
    if (!pending || selectedWorkspaceIdRef.current !== pending.workspaceId) return;
    const saved = readUploadResumes()[pending.resumeKey];
    if (!saved || saved.uploadId !== pending.uploadId) {
      setResourceUploadResumeForget(null);
      setResourceMessage("The saved upload recovery record changed, so no local record was cleared. Review the Library and retry the same file to read its current status.");
      return;
    }
    if (!writeUploadResume(pending.resumeKey, null)) {
      setResourceMessage("LiteCowork could not clear the saved upload recovery record. The server session was not changed.");
      return;
    }
    setResourceUploadResumeForget(null);
    setResourceMessage(`Local upload recovery details for “${pending.displayName}” were forgotten. The server-side upload session was not deleted. Review the Library before selecting this file again.`);
  };

  const loadMoreResources = async () => {
    const workspaceId = selectedWorkspaceIdRef.current;
    const cursor = resourceNextCursor;
    const generation = resourceListGeneration.current;
    if (!workspaceId || !cursor || resourcePageBusy) return;
    setResourcePageBusy(true);
    setResourceMessage(null);
    try {
      const page = await invoke<ResourcePageView>("list_resources", { workspaceId, cursor });
      if (generation !== resourceListGeneration.current || workspaceId !== selectedWorkspaceIdRef.current) return;
      const seen = new Set(resources.map((item) => item.resourceId));
      if (page.items.some((item) => seen.has(item.resourceId)) || page.nextCursor === cursor) {
        throw new Error("Resource catalog returned a repeated page or cursor.");
      }
      setResources((current) => {
        const existing = new Set(current.map((item) => item.resourceId));
        return [...current, ...page.items.filter((item) => !existing.has(item.resourceId))];
      });
      setResourceNextCursor(page.nextCursor);
    } catch (error) {
      if (generation === resourceListGeneration.current && workspaceId === selectedWorkspaceIdRef.current) {
        setResourceMessage(typeof error === "string" ? error : error instanceof Error ? error.message : "More Resources could not be loaded.");
      }
    } finally {
      setResourcePageBusy(false);
    }
  };

  const previewText = async (resourceId: string, displayName: string, revisionId: string, searchPin?: PreviewSearchPin) => {
    if (!selectedWorkspaceId) return;
    const generation = ++previewGeneration.current;
    setPreviewResourceId(resourceId);
    setPreviewResourceRevisionId(revisionId);
    setPreviewResourceName(displayName);
    setResourcePreview(null);
    setResourcePreviewHighlights(null);
    setPreviewError(null);
    try {
      if (searchPin && searchPin.matches.length > 0) {
        try {
          const preview = await invoke<ResourceSearchPreviewView>("preview_resource_text_with_provenance", {
            workspaceId: selectedWorkspaceId,
            resourceId,
            revisionId,
            expectedContentDigest: searchPin.contentDigest,
          });
          const validation = await validateResourceSourceHighlights({
            preview,
            expectedRevisionId: revisionId,
            expectedContentDigest: searchPin.contentDigest,
            matches: searchPin.matches,
          });
          if (generation === previewGeneration.current) {
            setResourcePreview(preview.text);
            setResourcePreviewHighlights(validation);
          }
          return;
        } catch {
          const plainText = await invoke<string>("preview_resource_text", {
            workspaceId: selectedWorkspaceId,
            resourceId,
            revisionId,
          });
          if (generation === previewGeneration.current) {
            setResourcePreview(plainText);
            setResourcePreviewHighlights({ kind: "plain", reason: "Search matches could not be verified against this exact preview." });
          }
          return;
        }
      }
      const content = await invoke<string>("preview_resource_text", {
        workspaceId: selectedWorkspaceId,
        resourceId,
        revisionId,
      });
      if (generation === previewGeneration.current) setResourcePreview(content);
    } catch (error) {
      if (generation === previewGeneration.current) {
        setPreviewError(typeof error === "string" ? error : "Text preview is unavailable.");
        setResourcePreviewHighlights(null);
      }
    }
  };

  const openArtifactSource = (ref: PinnedResourceRef) => {
    if (ref.workspace_id !== selectedWorkspaceIdRef.current) {
      setResourceMessage("This Artifact source belongs to another Workspace. Select that Workspace to open it.");
      return;
    }
    const key = resourceRefKey({ workspaceId: ref.workspace_id, resourceId: ref.resource_id, revisionId: ref.revision_id });
    const displayName = resources.find((resource) => resource.resourceId === ref.resource_id && resource.resourceRevisionId === ref.revision_id)?.displayName
      ?? resourceNameCache[key]
      ?? `Resource ${ref.resource_id}`;
    void previewText(ref.resource_id, displayName, ref.revision_id);
  };

  return {
    importFiles,
    pauseResourceImport,
    forgetResourceUploadResume,
    loadMoreResources,
    previewText,
    openArtifactSource,
  };
}
