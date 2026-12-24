import test from "node:test";
import assert from "node:assert/strict";

import {
  MeasuredHeightCache,
  SharedVisibilityObserver,
  computeSemanticWindow,
  type WindowableItem,
} from "../src/conversations/semantic-windowing.ts";

test("semantic windowing bounds a 2,000-item conversation to a compact mounted slice", () => {
  const items: WindowableItem[] = Array.from({ length: 2_000 }, (_, i) => ({
    id: `msg-${i}`,
    estimatedHeightPx: 120,
  }));
  const cache = new MeasuredHeightCache(120);

  // Mid-conversation scroll position
  const win = computeSemanticWindow(items, cache, 120_000, 900, 5);
  assert.equal(win.totalHeightPx, 240_000);
  // Viewport holds ~8 items + 5 overscan each side = ~18 mounted items (well under 40)
  assert.ok(win.mountedCount <= 22, `expected <= 22 mounted items, got ${win.mountedCount}`);
  assert.ok(win.startIndex >= 990 && win.startIndex <= 1000);
  assert.equal(
    win.topSpacerPx +
      (win.endIndex - win.startIndex) * 120 +
      win.bottomSpacerPx,
    win.totalHeightPx,
  );
});

test("measured height updates preserve exact total height and spacer invariants", () => {
  const items: WindowableItem[] = Array.from({ length: 100 }, (_, i) => ({
    id: `turn-${i}`,
  }));
  const cache = new MeasuredHeightCache(100);
  assert.equal(cache.set("turn-0", 420), true);
  assert.equal(cache.set("turn-0", 420), false); // idempotent
  assert.equal(cache.set("turn-5", 310), true);

  const win = computeSemanticWindow(items, cache, 500, 600, 2);
  // 2 customized items (420 + 310 = 730) + 98 * 100 = 10,530
  assert.equal(win.totalHeightPx, 10_530);
  let mountedHeight = 0;
  for (let i = win.startIndex; i < win.endIndex; i += 1) {
    mountedHeight += cache.get(items[i].id);
  }
  assert.equal(win.topSpacerPx + mountedHeight + win.bottomSpacerPx, win.totalHeightPx);
});

test("SharedVisibilityObserver tracks targets cleanly without browser globals", () => {
  const shared = new SharedVisibilityObserver();
  const fakeElA = {} as Element;
  const fakeElB = {} as Element;

  const unsubA = shared.observe(fakeElA, () => {});
  const unsubB = shared.observe(fakeElB, () => {});
  assert.equal(shared.observedCount, 2);

  unsubA();
  assert.equal(shared.observedCount, 1);

  shared.disconnect();
  assert.equal(shared.observedCount, 0);
  unsubB();
  assert.equal(shared.observedCount, 0);
});
