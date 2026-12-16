import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  TASK_CHANGED_ANNOUNCEMENT,
  buildSteerBody,
  controlOutcomeNote,
  taskControlAvailability,
  validateSteer,
} from "../src/tasks/task-control-state.ts";

describe("taskControlAvailability", () => {
  test("enablement comes from server allowed_commands only", () => {
    const availability = taskControlAvailability({
      operatorReady: true,
      allowedCommands: ["PAUSE", "STEER"],
      pending: null,
    });
    assert.equal(availability.PAUSE.allowed, true);
    assert.equal(availability.PAUSE.label, "Pause");
    assert.equal(availability.STEER.allowed, true);
    assert.equal(availability.RESUME.allowed, false);
    assert.match(availability.RESUME.reason, /paused/);
    assert.equal(availability.CANCEL.allowed, false);
  });

  test("absent allowed_commands fails closed for every control", () => {
    const availability = taskControlAvailability({
      operatorReady: true,
      allowedCommands: undefined,
      pending: null,
    });
    for (const command of ["PAUSE", "RESUME", "STEER", "CANCEL"] as const) {
      assert.equal(availability[command].allowed, false, command);
      assert.match(availability[command].reason, /did not provide allowed commands/);
    }
  });

  test("offline disables everything with a repair reason", () => {
    const availability = taskControlAvailability({
      operatorReady: false,
      allowedCommands: ["PAUSE", "RESUME", "STEER", "CANCEL"],
      pending: null,
    });
    assert.equal(availability.PAUSE.allowed, false);
    assert.match(availability.PAUSE.reason, /offline/);
  });

  test("pending command shows in-progress label and blocks others", () => {
    const availability = taskControlAvailability({
      operatorReady: true,
      allowedCommands: ["PAUSE", "RESUME", "STEER", "CANCEL"],
      pending: "PAUSE",
    });
    assert.equal(availability.PAUSE.label, "Pausing");
    assert.equal(availability.PAUSE.allowed, false);
    assert.equal(availability.RESUME.allowed, false);
    assert.equal(availability.CANCEL.label, "Cancel");
  });
});

describe("validateSteer", () => {
  test("rejects empty and oversize messages before send", () => {
    assert.match(
      validateSteer({ message: "  ", classification: "CHAT_ONLY", expectedTaskSpecRevision: null }) ?? "",
      /Write a steering message/,
    );
    assert.match(
      validateSteer({ message: "x".repeat(16001), classification: "CHAT_ONLY", expectedTaskSpecRevision: null }) ?? "",
      /16,000/,
    );
    assert.equal(
      validateSteer({ message: "hello", classification: "CHAT_ONLY", expectedTaskSpecRevision: null }),
      null,
    );
  });

  test("TASK_SPEC_CHANGE requires a base spec revision", () => {
    assert.match(
      validateSteer({ message: "change", classification: "TASK_SPEC_CHANGE", expectedTaskSpecRevision: null }) ?? "",
      /spec revision/,
    );
    assert.equal(
      validateSteer({ message: "change", classification: "TASK_SPEC_CHANGE", expectedTaskSpecRevision: 2 }),
      null,
    );
  });
});

describe("buildSteerBody and outcome notes", () => {
  test("spec-change body carries the base revision; chat body omits it", () => {
    assert.deepEqual(
      buildSteerBody({ message: "m", classification: "TASK_SPEC_CHANGE", expectedTaskSpecRevision: 3 }),
      { message: "m", classification: "TASK_SPEC_CHANGE", expected_task_spec_revision: 3 },
    );
    assert.deepEqual(
      buildSteerBody({ message: "m", classification: "CHAT_ONLY", expectedTaskSpecRevision: null }),
      { message: "m", classification: "CHAT_ONLY" },
    );
  });

  test("outcome notes and stale announcement match the contract strings", () => {
    assert.equal(TASK_CHANGED_ANNOUNCEMENT, "This Task changed; showing the latest state.");
    assert.equal(controlOutcomeNote("STEER", "CHAT_ONLY"), "Note sent to lead.");
    assert.match(controlOutcomeNote("STEER", "TASK_SPEC_CHANGE"), /spec revision/);
    assert.equal(controlOutcomeNote("PAUSE"), "Pause requested.");
  });
});
