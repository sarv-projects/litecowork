import test from "node:test";
import assert from "node:assert/strict";
import {
  ConversationStreamController,
  type ConversationStreamDriver,
  type StreamEnvelope,
} from "../src/conversations/conversation-stream.ts";
import { emptyPresentationStream } from "../src/presentation/presentation-stream.ts";
import { mergeConversationStreamSnapshot, parseConversationSnapshot } from "../src/conversations/conversation-view.ts";

const workspaceId = "workspace-1";
const conversationId = "conversation-1";

function snapshot(messageIds: string[], overrides: Record<string, unknown> = {}) {
  return {
    workspace_id: workspaceId,
    conversation_id: conversationId,
    projection_revision: 1,
    stream_cursor: "inner-history-cursor",
    origin_sequence: "12",
    items: messageIds.map((messageId, index) => ({
      message: {
        message_id: messageId,
        conversation_id: conversationId,
        author: { principal_id: "user-1", kind: "USER" },
        role: "USER",
        content: [{ kind: "TEXT", text: messageId }],
        created_at: `2026-10-11T12:00:${String(index).padStart(2, "0")}Z`,
      },
      rich_presentation: null,
      linked_items: [],
    })),
    next_cursor: null,
    active_turn: null,
    ...overrides,
  };
}

function projection(cursor: string, messageIds: string[], projectionRevision = 1) {
  return {
    type: "projection",
    workspace_id: workspaceId,
    projection_type: "conversation_presentation",
    projection_revision: projectionRevision,
    cursor,
    payload: {
      conversation_id: conversationId,
      stream_cursor: `history-${projectionRevision}`,
      origin_sequence: String(projectionRevision),
      items: snapshot(messageIds).items,
      next_cursor: null,
      active_turn: null,
    },
  };
}

function view(messageIds: string[], overrides: Record<string, unknown> = {}) {
  return parseConversationSnapshot(snapshot(messageIds, overrides), workspaceId, conversationId);
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

class FakeDriver implements ConversationStreamDriver {
  listener: ((envelope: StreamEnvelope) => void) | null = null;
  starts: Array<{ sessionId: string; resumeCursor: string | null }> = [];
  stops: string[] = [];
  acknowledgements: Array<{ sessionId: string; frameId: string }> = [];
  failedFrameId: string | null = null;
  private sequence = 0;

  async listen(listener: (envelope: StreamEnvelope) => void) {
    this.listener = listener;
    return () => { if (this.listener === listener) this.listener = null; };
  }
  async start(input: { sessionId: string; workspaceId: string; conversationId: string; resumeCursor: string | null }) {
    this.starts.push({ sessionId: input.sessionId, resumeCursor: input.resumeCursor });
  }
  async stop(sessionId: string) { this.stops.push(sessionId); }
  async acknowledge(sessionId: string, frameId: string) {
    this.acknowledgements.push({ sessionId, frameId });
    if (frameId === this.failedFrameId) throw new Error("native stream stopped");
  }
  newSessionId() { return `stream-${++this.sequence}`; }
  emit(envelope: StreamEnvelope) { this.listener?.(envelope); }
}

test("live snapshots merge without dropping messages from explicitly loaded pages", () => {
  const olderPages = view(["message-1", "message-2"], { next_cursor: "message-2" });
  const live = view(["message-1", "message-2", "message-3"], { projection_revision: 3, next_cursor: "message-3" });
  const merged = mergeConversationStreamSnapshot(olderPages, live, workspaceId, conversationId);
  assert.deepEqual(merged.messages.map(message => message.message_id), ["message-1", "message-2", "message-3"]);
  assert.equal(merged.next_cursor, "message-3");
  assert.throws(() => mergeConversationStreamSnapshot(olderPages, { ...live, conversation_id: "conversation-2" }, workspaceId, conversationId), /selected Conversation/);
});

test("stream frames are fenced to the selected Conversation and accepted cursor", async () => {
  const driver = new FakeDriver();
  const states: Array<{ cursor: string | null; conversationId: string | null }> = [];
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, state => {
    states.push({ cursor: state.cursor, conversationId: state.conversationSnapshot?.conversation_id ?? null });
  }, () => {}, async () => new Promise<void>(() => {}));
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const sessionId = driver.starts[0]!.sessionId;
  driver.emit({
    sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-1",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "resume-cursor-1", max_frame_bytes: 1024 },
  });
  driver.emit({ sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-2", frame: projection("applied-cursor", ["message-1"], 1) });
  driver.emit({ sessionId, workspaceId, conversationId: "conversation-2", kind: "frame", frameId: "frame-3", frame: projection("foreign-cursor", ["message-2"], 2) });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(states.at(-1), { cursor: "applied-cursor", conversationId });
  await controller.dispose();
  assert.deepEqual(driver.stops, [sessionId]);
  assert.deepEqual(driver.acknowledgements, [
    { sessionId, frameId: "frame-1" },
    { sessionId, frameId: "frame-2" },
    { sessionId, frameId: "frame-3" },
  ]);
});

test("auxiliary permission frames reach their owner consumer even when presentation state is unchanged", async () => {
  const driver = new FakeDriver();
  const frames: unknown[] = [];
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, () => {}, () => {}, async () => {}, frame => frames.push(frame));
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const sessionId = driver.starts[0]!.sessionId;
  const permissionFrame = {
    type: "turn.permission", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, sequence: 1, prompt_token: "a".repeat(64),
    state: "PENDING", action: "writeFile", explanation: null, resource_count: 0, resources: [], decision: null,
  };
  driver.emit({ sessionId, workspaceId, conversationId, kind: "frame", frameId: "permission-1", frame: permissionFrame });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(frames, [permissionFrame]);
  assert.deepEqual(driver.acknowledgements, [{ sessionId, frameId: "permission-1" }]);
  await controller.dispose();
});

test("reconnect resumes only from the last accepted outer cursor", async () => {
  const driver = new FakeDriver();
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, () => {}, () => {}, async () => {});
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const first = driver.starts[0]!;
  driver.emit({
    sessionId: first.sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-1",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "base-cursor", max_frame_bytes: 1024 },
  });
  driver.emit({ sessionId: first.sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-2", frame: projection("last-applied", ["message-1"], 1) });
  driver.emit({ sessionId: first.sessionId, workspaceId, conversationId, kind: "error", message: "connection closed" });
  for (let attempts = 0; attempts < 20 && driver.starts.length < 2; attempts++) await new Promise(resolve => setImmediate(resolve));
  assert.equal(driver.starts[1]?.resumeCursor, "last-applied");
  await controller.dispose();
});

test("a reconnected ready frame triggers one permission-state reconciliation", async () => {
  const driver = new FakeDriver();
  const retry = deferred<void>();
  let reconnectCount = 0;
  const controller = new ConversationStreamController(
    workspaceId,
    conversationId,
    driver,
    () => {},
    () => {},
    () => retry.promise,
    undefined,
    () => { reconnectCount += 1; },
  );
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const first = driver.starts[0]!;
  driver.emit({
    sessionId: first.sessionId, workspaceId, conversationId, kind: "frame", frameId: "ready-1",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "base-cursor", max_frame_bytes: 1024 },
  });
  assert.equal(reconnectCount, 0, "the initial stream does not need reconnect reconciliation");
  driver.emit({ sessionId: first.sessionId, workspaceId, conversationId, kind: "error", message: "connection closed" });
  await new Promise(resolve => setImmediate(resolve));
  retry.resolve();
  for (let attempts = 0; attempts < 20 && driver.starts.length < 2; attempts++) await new Promise(resolve => setImmediate(resolve));
  const second = driver.starts[1]!;
  driver.emit({
    sessionId: second.sessionId, workspaceId, conversationId, kind: "frame", frameId: "ready-2",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "base-cursor", max_frame_bytes: 1024 },
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(reconnectCount, 1, "the resumed stream requires an exact permission snapshot");
  await controller.dispose();
});

test("acknowledgement failure reconnects from the cursor already reduced by the UI", async () => {
  const driver = new FakeDriver();
  driver.failedFrameId = "frame-2";
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, () => {}, () => {}, async () => {});
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const first = driver.starts[0]!;
  driver.emit({
    sessionId: first.sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-1",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "base-cursor", max_frame_bytes: 1024 },
  });
  driver.emit({
    sessionId: first.sessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-2",
    frame: projection("last-applied", ["message-1"], 1),
  });
  for (let attempts = 0; attempts < 20 && driver.starts.length < 2; attempts++) await new Promise(resolve => setImmediate(resolve));
  assert.equal(driver.starts[1]?.resumeCursor, "last-applied");
  await controller.dispose();
});

test("turn.delta paints coalesce to one animation frame while control frames flush in order (001-T34)", async () => {
  const scheduled = new Set<() => void>();
  const paintScheduler = {
    schedule(callback: () => void) {
      scheduled.add(callback);
      return { cancel: () => { scheduled.delete(callback); } };
    },
  };
  const flushPaints = () => {
    const callbacks = [...scheduled];
    scheduled.clear();
    for (const callback of callbacks) callback();
  };
  const driver = new FakeDriver();
  const notifications: Array<{ frameType: string; text: string }> = [];
  const controller = new ConversationStreamController(
    workspaceId,
    conversationId,
    driver,
    (state, frame) => {
      const turn = Object.values(state.turns)[0];
      notifications.push({
        frameType: (frame as { type?: string })?.type ?? "none",
        text: turn?.text ?? "",
      });
    },
    () => {},
    async () => new Promise<void>(() => {}),
    undefined,
    undefined,
    { paintScheduler },
  );
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const sessionId = driver.starts[0]!.sessionId;
  const emit = (frameId: string, frame: unknown) =>
    driver.emit({ sessionId, workspaceId, conversationId, kind: "frame", frameId, frame });
  emit("frame-ready", { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "cursor-1", max_frame_bytes: 1024 });
  emit("frame-projection", projection("cursor-2", ["message-1"], 1));
  notifications.length = 0;

  const delta = (frameId: string, sequence: number, text: string) => emit(frameId, {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId, turn_id: "turn-1",
    retry_ordinal: 0, agent_session_id: "session-1", sequence, text_delta: text,
  });
  delta("frame-d1", 1, "Hel");
  delta("frame-d2", 2, "lo");
  // Reduction and stream credit already happened; only the paint is deferred.
  assert.equal(controller.state.turns[JSON.stringify([conversationId, "turn-1", 0])]?.text, "Hello");
  assert.equal(driver.acknowledgements.length, 4, "every ordered frame is acknowledged immediately");
  assert.deepEqual(notifications, [], "no paint notification before the animation frame");
  flushPaints();
  assert.deepEqual(notifications, [{ frameType: "turn.delta", text: "Hello" }], "one coalesced paint with full ordered text");

  // A terminal frame flushes the pending delta paint first, then delivers immediately.
  delta("frame-d3", 3, "!");
  emit("frame-settled", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId, turn_id: "turn-1",
    retry_ordinal: 0, agent_session_id: "session-1", committed_message_id: "message-2",
  });
  assert.deepEqual(notifications, [
    { frameType: "turn.delta", text: "Hello" },
    { frameType: "turn.delta", text: "Hello!" },
    { frameType: "turn.settled", text: "" },
  ]);
  assert.equal(scheduled.size, 0, "no paint remains scheduled after the terminal flush");
  await controller.dispose();
});

test("an event from an obsolete session cannot change the current state", async () => {
  const driver = new FakeDriver();
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, () => {}, () => {}, async () => new Promise<void>(() => {}));
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const oldSessionId = driver.starts[0]!.sessionId;
  await controller.dispose();
  driver.emit({
    sessionId: oldSessionId, workspaceId, conversationId, kind: "frame", frameId: "frame-1",
    frame: { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "late", max_frame_bytes: 1024 },
  });
  assert.equal(controller.state, emptyPresentationStream);
});

test("P0-04: delta -> committed settlement -> delayed STOP_UNCONFIRMED, duplicates, reconnect hydration, and genuine unconfirmed stop", async () => {
  const driver = new FakeDriver();
  const controller = new ConversationStreamController(
    workspaceId,
    conversationId,
    driver,
    () => {},
    () => {},
    async () => {},
  );
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const session1 = driver.starts[0]!.sessionId;
  const emit = (sessionId: string, frameId: string, frame: unknown) =>
    driver.emit({ sessionId, workspaceId, conversationId, kind: "frame", frameId, frame });

  emit(session1, "f-ready", { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "c-1", max_frame_bytes: 1024 });
  emit(session1, "f-proj-1", projection("c-2", ["message-1"], 1));

  // Turn 1: stream delta -> committed settlement -> duplicate settlement -> delayed STOP_UNCONFIRMED.
  emit(session1, "f-d1", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-1", sequence: 1, text_delta: "Verified reply",
  });
  const key1 = JSON.stringify([conversationId, "turn-1", 0]);
  assert.equal(controller.state.turns[key1]?.text, "Verified reply");

  emit(session1, "f-settle-commit", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-1", committed_message_id: "message-2",
  });
  assert.equal(controller.state.turns[key1], undefined, "committed settlement clears transient turn");

  // Duplicate committed settlement + delayed STOP_UNCONFIRMED on the same attempt.
  emit(session1, "f-settle-dup", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-1", committed_message_id: "message-2",
  });
  emit(session1, "f-stop-late", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-1", recovery_state: "STOP_UNCONFIRMED",
  });
  assert.equal(controller.state.turns[key1], undefined, "delayed STOP_UNCONFIRMED cannot resurrect a committed turn");

  // History hydration commits message-2 exactly once.
  emit(session1, "f-proj-2", projection("c-3", ["message-1", "message-2"], 2));
  assert.deepEqual(
    controller.state.conversationSnapshot?.messages.map(m => m.message_id),
    ["message-1", "message-2"],
  );

  // Reconnect and replay delayed STOP_UNCONFIRMED after history hydration.
  driver.emit({ sessionId: session1, workspaceId, conversationId, kind: "error", message: "connection closed" });
  for (let attempts = 0; attempts < 20 && driver.starts.length < 2; attempts++) {
    await new Promise(resolve => setImmediate(resolve));
  }
  const session2 = driver.starts[1]!.sessionId;
  emit(session2, "f-ready-2", { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "c-3", max_frame_bytes: 1024 });
  emit(session2, "f-proj-3", projection("c-4", ["message-1", "message-2"], 3));
  emit(session2, "f-stop-after-reconnect", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-1", recovery_state: "STOP_UNCONFIRMED",
  });
  assert.equal(controller.state.turns[key1], undefined, "late STOP_UNCONFIRMED after reconnect stays ignored");

  // Turn 2: genuine unconfirmed stop (no committed_message_id) surfaces STOP_UNCONFIRMED.
  emit(session2, "f-t2-d1", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-2", retry_ordinal: 0, agent_session_id: "agent-sess-2", sequence: 1, text_delta: "Partial output",
  });
  emit(session2, "f-t2-stop", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-2", retry_ordinal: 0, agent_session_id: "agent-sess-2", recovery_state: "STOP_UNCONFIRMED",
  });
  const key2 = JSON.stringify([conversationId, "turn-2", 0]);
  assert.equal(controller.state.turns[key2]?.state, "INCOMPLETE");
  assert.equal(controller.state.turns[key2]?.recoveryState, "STOP_UNCONFIRMED");
  assert.equal(controller.state.turns[key2]?.text, "Partial output");
  await controller.dispose();
});

test("P0-05: foreign-session settlement before first delta cannot block legitimate delta, agent switch, or retry", async () => {
  const driver = new FakeDriver();
  const controller = new ConversationStreamController(workspaceId, conversationId, driver, () => {}, () => {}, async () => new Promise<void>(() => {}));
  controller.start();
  await new Promise(resolve => setImmediate(resolve));
  const sessionId = driver.starts[0]!.sessionId;
  const emit = (frameId: string, frame: unknown) =>
    driver.emit({ sessionId, workspaceId, conversationId, kind: "frame", frameId, frame });

  emit("f-ready", { type: "stream.ready", workspace_id: workspaceId, projection_version: 1, cursor: "c-1", max_frame_bytes: 1024 });
  emit("f-proj", projection("c-2", ["message-1"], 1));

  // Foreign session settles retry_ordinal 0 BEFORE legitimate agent-sess-real sends delta 1.
  emit("f-foreign-settle", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-foreign", recovery_state: "STOP_UNCONFIRMED",
  });
  // Legitimate session delta 1 must still render and replace the unbound foreign notice.
  emit("f-real-d1", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-real", sequence: 1, text_delta: "Real agent response",
  });
  const key0 = JSON.stringify([conversationId, "turn-1", 0]);
  assert.equal(controller.state.turns[key0]?.state, "STREAMING");
  assert.equal(controller.state.turns[key0]?.agentSessionId, "agent-sess-real");
  assert.equal(controller.state.turns[key0]?.text, "Real agent response");

  // Another foreign-session delta/settlement cannot corrupt the bound attempt.
  emit("f-foreign-d2", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-foreign", sequence: 2, text_delta: "CORRUPT",
  });
  emit("f-foreign-settle-2", {
    type: "turn.settled", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-foreign", committed_message_id: "forged-msg",
  });
  assert.equal(controller.state.turns[key0]?.text, "Real agent response");
  assert.equal(controller.state.turns[key0]?.state, "STREAMING");

  // Retry (retry_ordinal 1) after switching to a new agent session renders cleanly and fences retry 0.
  emit("f-retry-d1", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 1, agent_session_id: "agent-sess-switched", sequence: 1, text_delta: "Switched agent retry",
  });
  const key1 = JSON.stringify([conversationId, "turn-1", 1]);
  assert.equal(controller.state.turns[key1]?.agentSessionId, "agent-sess-switched");
  assert.equal(controller.state.turns[key1]?.text, "Switched agent retry");

  // Late frame from old retry 0 is fenced out once retry 1 is active.
  emit("f-stale-retry0", {
    type: "turn.delta", workspace_id: workspaceId, conversation_id: conversationId,
    turn_id: "turn-1", retry_ordinal: 0, agent_session_id: "agent-sess-real", sequence: 2, text_delta: " late",
  });
  assert.equal(controller.state.turns[key0]?.text, "Real agent response");
  await controller.dispose();
});
