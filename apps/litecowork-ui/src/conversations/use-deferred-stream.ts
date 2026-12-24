/**
 * React 19 streaming responsiveness helpers (Phase B).
 *
 * Uses `useDeferredValue` and `startTransition` so high-frequency 50 ms
 * coalesced text deltas and large filter/search updates keep user typing and
 * button clicks under the 20 ms interaction budget.
 */

import { startTransition, useDeferredValue, useState } from "react";

export interface DeferredStreamState<T> {
  /** Authoritative latest value (updates immediately on urgent input). */
  readonly value: T;
  /** React 19 deferred projection for expensive markdown/list rendering. */
  readonly deferredValue: T;
  /** True while React is catching up to a newer streaming frame. */
  readonly isStale: boolean;
  /** Schedule a non-urgent streaming update inside a React 19 transition. */
  readonly updateDeferred: (next: T | ((prev: T) => T)) => void;
  /** Update immediately (e.g., user typing or explicit reset). */
  readonly updateImmediate: (next: T | ((prev: T) => T)) => void;
}

export function useDeferredStreamValue<T>(initialValue: T): DeferredStreamState<T> {
  const [value, setValue] = useState<T>(initialValue);
  const deferredValue = useDeferredValue(value);

  const updateDeferred = (next: T | ((prev: T) => T)) => {
    startTransition(() => {
      setValue(next);
    });
  };

  return {
    value,
    deferredValue,
    isStale: deferredValue !== value,
    updateDeferred,
    updateImmediate: setValue,
  };
}
