import { useState } from "react";
import type { ConnectionsApi } from "./desktop-connections-api.ts";
import {
  connectionStatusView,
  goldenReadAction,
  goldenWriteAction,
  remoteRevocationMessage,
  type ConnectionListItem,
} from "./connections-state.ts";

type Props = {
  api: ConnectionsApi;
  connection: ConnectionListItem;
  onOpenNeedsYou?: () => void;
};

/**
 * Connection detail with fail-closed golden read/write. CONNECTED alone never
 * invents a grant, Approval, or provider comment.
 */
export function ConnectionDetail({ api, connection, onOpenNeedsYou }: Props) {
  const status = connectionStatusView(connection.status);
  const read = goldenReadAction(status);
  const write = goldenWriteAction(status);
  const [owner, setOwner] = useState("");
  const [repo, setRepo] = useState("");
  const [conversationId, setConversationId] = useState("");
  const [issueNumber, setIssueNumber] = useState("1");
  const [commentBody, setCommentBody] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  async function runIssueGrant() {
    if (!read.allowed || busy) return;
    const repositoryOwner = owner.trim();
    const repositoryName = repo.trim();
    const conversation = conversationId.trim();
    if (!repositoryOwner || !repositoryName || !conversation) {
      setNotice("Enter repository owner, name, and Conversation id to issue a connector read grant.");
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const result = await api.issueConnectorReadGrant(
        connection.connectionId,
        conversation,
        repositoryOwner,
        repositoryName,
        crypto.randomUUID(),
      );
      if (result.kind === "refused") {
        setNotice(result.message);
      } else {
        setNotice("Connector read grant is ACTIVE for this repository. CONNECTED alone never implied a grant.");
      }
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : "Connector read grant failed.");
    } finally {
      setBusy(false);
    }
  }

  async function runRead() {
    if (!read.allowed || busy) return;
    const repositoryOwner = owner.trim();
    const repositoryName = repo.trim();
    if (!repositoryOwner || !repositoryName) {
      setNotice("Enter repository owner and name for golden read.");
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const result = await api.goldenRead(
        connection.connectionId,
        repositoryOwner,
        repositoryName,
        crypto.randomUUID(),
      );
      if (result.kind === "refused") {
        setNotice(result.message);
      } else {
        setNotice("Golden read completed. Projection contains no tokens.");
      }
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : "Golden read failed.");
    } finally {
      setBusy(false);
    }
  }

  async function runWrite() {
    if (!write.allowed || busy) return;
    const repositoryOwner = owner.trim();
    const repositoryName = repo.trim();
    const issue = Number.parseInt(issueNumber, 10);
    const body = commentBody.trim();
    if (!repositoryOwner || !repositoryName || !Number.isInteger(issue) || issue < 1 || !body) {
      setNotice("Enter owner, repository, issue number, and exact comment body for golden write.");
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const result = await api.goldenWrite(
        connection.connectionId,
        repositoryOwner,
        repositoryName,
        issue,
        body,
        crypto.randomUUID(),
      );
      if (result.kind === "refused") {
        setNotice(
          result.status === 503
            ? `${result.message} Approve the exact preview in Needs You first if an Approval is missing.`
            : result.message,
        );
      } else {
        setNotice("Golden write settled. Provider comments are never invented from CONNECTED alone.");
      }
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : "Golden write failed.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="discover-row__details" aria-live="polite">
      <p>Connection ID: {connection.connectionId}</p>
      <p>Updated: {connection.updatedAt} · Version: {connection.version}</p>
      {remoteRevocationMessage(connection.remoteRevocation) && (
        <p role="note">{remoteRevocationMessage(connection.remoteRevocation)}</p>
      )}

      <fieldset className="discover-connections__golden" disabled={busy}>
        <legend>Golden repository actions</legend>
        <p className="discover-row__review-note">
          CONNECTED alone is never enough. Read needs an exact connector grant; write needs Needs You Approval for the exact body digest.
        </p>
        <label>
          Repository owner
          <input
            type="text"
            value={owner}
            onChange={event => setOwner(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        <label>
          Repository name
          <input
            type="text"
            value={repo}
            onChange={event => setRepo(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        <label>
          Conversation id (grant scope)
          <input
            type="text"
            value={conversationId}
            onChange={event => setConversationId(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
        </label>
        <button
          type="button"
          className="discover-row__action"
          disabled={!read.allowed || busy}
          aria-describedby={`grant-issue-reason-${connection.connectionId}`}
          onClick={() => void runIssueGrant()}
        >
          Issue connector read grant
        </button>
        <small id={`grant-issue-reason-${connection.connectionId}`}>
          {read.reason || "Owner-issues ACTIVE github.issues.read for this Connection + repository under a Conversation."}
        </small>
        <button
          type="button"
          className="discover-row__action"
          disabled={!read.allowed || busy}
          aria-describedby={`golden-read-reason-${connection.connectionId}`}
          onClick={() => void runRead()}
        >
          Golden read issues
        </button>
        <small id={`golden-read-reason-${connection.connectionId}`}>
          {read.reason || "Calls authenticated golden-read; fails closed without grant/keystore/Invocation."}
        </small>

        <label>
          Issue number
          <input
            type="number"
            min={1}
            step={1}
            value={issueNumber}
            onChange={event => setIssueNumber(event.target.value)}
          />
        </label>
        <label>
          Exact comment body
          <textarea
            value={commentBody}
            onChange={event => setCommentBody(event.target.value)}
            rows={3}
            spellCheck={false}
          />
        </label>
        <button
          type="button"
          className="discover-row__action"
          disabled={!write.allowed || busy}
          aria-describedby={`golden-write-reason-${connection.connectionId}`}
          onClick={() => void runWrite()}
        >
          Golden write comment
        </button>
        <small id={`golden-write-reason-${connection.connectionId}`}>
          {write.reason || "Preview must match an APPROVED Needs You digest; never invents a comment."}
        </small>
        {onOpenNeedsYou && (
          <button type="button" className="text-button" disabled={busy} onClick={onOpenNeedsYou}>
            Open Needs You for Approval
          </button>
        )}
      </fieldset>

      {notice && <p className="discover-page__status" role="status">{notice}</p>}
    </div>
  );
}
