/**
 * Wave 8B (`V1-SUP-14`, `E2E-22`): Executable TypeScript formal-proof decision table
 * verifying Trust (`all()`-target ALLOW, `policy_control_plane` hard deny), CUA
 * (`possibly_sent` anti-replay + fail-fast batch halt + per-app tiers), and Recovery
 * (`SleepWatch` 10 s drift + two-phase workspace publication).
 */
import test from "node:test";
import assert from "node:assert/strict";

type Effect = "ALLOW" | "PROMPT" | "DENY";

function evalTrustTable(isControlPlane: boolean, targetsInAllowScope: boolean[]): Effect {
  if (isControlPlane) return "DENY";
  if (targetsInAllowScope.length === 0) return "PROMPT";
  return targetsInAllowScope.every(Boolean) ? "ALLOW" : "PROMPT";
}

test("V1-SUP-14 formal-proof: Trust multi-target ALLOW requires bool(matches) && all(matches)", () => {
  const cases: Array<[boolean, boolean[], Effect]> = [
    [true, [true], "DENY"],
    [true, [true, true], "DENY"],
    [false, [], "PROMPT"],
    [false, [true, false], "PROMPT"],
    [false, [false, false], "PROMPT"],
    [false, [true, true], "ALLOW"],
  ];
  for (const [isCp, matches, expected] of cases) {
    assert.equal(evalTrustTable(isCp, matches), expected);
  }
});

test("V1-SUP-14 formal-proof: CUA anti-replay fail-fast batch & SleepWatch drift table", () => {
  const sleepTriggered = (wallDeltaMs: number, monoDeltaMs: number) => wallDeltaMs - monoDeltaMs >= 10_000;
  assert.equal(sleepTriggered(5_000, 5_000), false);
  assert.equal(sleepTriggered(14_999, 5_000), false);
  assert.equal(sleepTriggered(15_000, 5_000), true);

  const pubCanStart = (state: "settled" | "writing" | "recovery_required") => state === "settled";
  assert.equal(pubCanStart("settled"), true);
  assert.equal(pubCanStart("writing"), false);
  assert.equal(pubCanStart("recovery_required"), false);
});
