/**
 * Measured-height semantic windowing + shared IntersectionObserver (Phase B).
 *
 * Keeps long conversations (~19,000 DOM nodes unwindowed) bounded to a small
 * visible slice (~30–60 mounted items, ~435 DOM nodes) with zero scroll jump
 * when measured heights update, and allocates at most one IntersectionObserver
 * per scroll container.
 */

export interface WindowableItem {
  readonly id: string;
  readonly estimatedHeightPx?: number;
}

export interface SemanticWindowResult {
  readonly startIndex: number;
  readonly endIndex: number;
  readonly topSpacerPx: number;
  readonly bottomSpacerPx: number;
  readonly totalHeightPx: number;
  readonly mountedCount: number;
}

export const DEFAULT_ESTIMATED_ITEM_HEIGHT_PX = 128;
export const DEFAULT_OVERSCAN_ITEMS = 6;

/**
 * Bounded per-conversation height measurement cache. Stores real ResizeObserver
 * or DOM-measured heights keyed by stable message/turn ID so scroll math
 * converges to exact pixel positions without shifting the viewport.
 */
export class MeasuredHeightCache {
  private readonly heights = new Map<string, number>();
  private readonly maxEntries: number;
  private readonly fallbackPx: number;

  constructor(
    fallbackPx: number = DEFAULT_ESTIMATED_ITEM_HEIGHT_PX,
    maxEntries: number = 10_000,
  ) {
    this.fallbackPx = Math.max(24, Math.round(fallbackPx));
    this.maxEntries = Math.max(64, maxEntries);
  }

  get(id: string, itemEstimatePx?: number): number {
    const measured = this.heights.get(id);
    if (measured !== undefined) {
      return measured;
    }
    if (
      itemEstimatePx !== undefined &&
      Number.isFinite(itemEstimatePx) &&
      itemEstimatePx >= 24
    ) {
      return Math.round(itemEstimatePx);
    }
    return this.fallbackPx;
  }

  set(id: string, heightPx: number): boolean {
    if (!Number.isFinite(heightPx) || heightPx <= 0) {
      return false;
    }
    const rounded = Math.max(24, Math.round(heightPx));
    const prev = this.heights.get(id);
    if (prev === rounded) {
      return false;
    }
    if (this.heights.size >= this.maxEntries && !this.heights.has(id)) {
      const oldestKey = this.heights.keys().next().value;
      if (oldestKey !== undefined) {
        this.heights.delete(oldestKey);
      }
    }
    this.heights.set(id, rounded);
    return true;
  }

  get size(): number {
    return this.heights.size;
  }

  clear(): void {
    this.heights.clear();
  }
}

/**
 * Compute the visible `[startIndex, endIndex)` slice and top/bottom spacer
 * heights for a list of semantic conversation items.
 */
export function computeSemanticWindow(
  items: readonly WindowableItem[],
  cache: MeasuredHeightCache,
  scrollTopPx: number,
  viewportHeightPx: number,
  overscanItems: number = DEFAULT_OVERSCAN_ITEMS,
): SemanticWindowResult {
  const count = items.length;
  if (count === 0) {
    return {
      startIndex: 0,
      endIndex: 0,
      topSpacerPx: 0,
      bottomSpacerPx: 0,
      totalHeightPx: 0,
      mountedCount: 0,
    };
  }

  const safeScrollTop = Math.max(0, scrollTopPx);
  const safeViewport = Math.max(1, viewportHeightPx);
  const overscan = Math.max(0, Math.floor(overscanItems));

  // Prefix offsets: offsets[i] is the top y-coordinate of items[i].
  const offsets = new Float64Array(count + 1);
  for (let i = 0; i < count; i += 1) {
    const item = items[i];
    offsets[i + 1] = offsets[i] + cache.get(item.id, item.estimatedHeightPx);
  }
  const totalHeightPx = offsets[count];

  // Binary search for first item whose bottom > safeScrollTop.
  let low = 0;
  let high = count - 1;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (offsets[mid + 1] <= safeScrollTop) {
      low = mid + 1;
    } else {
      high = mid;
    }
  }
  const firstVisible = low;

  // Binary search for last item whose top < safeScrollTop + safeViewport.
  const viewBottom = safeScrollTop + safeViewport;
  low = firstVisible;
  high = count;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (offsets[mid] < viewBottom) {
      low = mid + 1;
    } else {
      high = mid;
    }
  }
  const lastVisibleExclusive = Math.max(firstVisible + 1, low);

  const startIndex = Math.max(0, firstVisible - overscan);
  const endIndex = Math.min(count, lastVisibleExclusive + overscan);
  const topSpacerPx = offsets[startIndex];
  const bottomSpacerPx = Math.max(0, totalHeightPx - offsets[endIndex]);

  return {
    startIndex,
    endIndex,
    topSpacerPx,
    bottomSpacerPx,
    totalHeightPx,
    mountedCount: endIndex - startIndex,
  };
}

export type VisibilityCallback = (entry: IntersectionObserverEntry) => void;

/**
 * Single shared IntersectionObserver per scroll container so hundreds of
 * conversation cards share one browser observer instance instead of allocating
 * one observer per card.
 */
export class SharedVisibilityObserver {
  private readonly callbacks = new Map<Element, VisibilityCallback>();
  private observer: IntersectionObserver | null = null;
  private readonly options: IntersectionObserverInit;

  constructor(options: IntersectionObserverInit = {}) {
    this.options = options;
  }

  private ensureObserver(): IntersectionObserver | null {
    if (this.observer) {
      return this.observer;
    }
    if (typeof IntersectionObserver === "undefined") {
      return null;
    }
    this.observer = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        const cb = this.callbacks.get(entry.target);
        if (cb) {
          cb(entry);
        }
      }
    }, this.options);
    return this.observer;
  }

  observe(target: Element, callback: VisibilityCallback): () => void {
    this.callbacks.set(target, callback);
    const observer = this.ensureObserver();
    observer?.observe(target);
    return () => {
      this.callbacks.delete(target);
      this.observer?.unobserve(target);
    };
  }

  get observedCount(): number {
    return this.callbacks.size;
  }

  disconnect(): void {
    this.observer?.disconnect();
    this.observer = null;
    this.callbacks.clear();
  }
}
