/**
 * Wave 6C: `NG-P1-01`/`02` local WASM+GGUF TTS sentence chunker & barge-in
 * state machine, plus `NG-P2-E2`/`E3` waveform HUD normalizer & OCR cleaner.
 */

export type TtsPlaybackPhase = "idle" | "speaking" | "interrupted";

export interface TtsBargeInState {
  phase: TtsPlaybackPhase;
  activeUtteranceId: string | null;
  queue: string[];
  bargeInCount: number;
}

export function createTtsBargeInState(): TtsBargeInState {
  return {
    phase: "idle",
    activeUtteranceId: null,
    queue: [],
    bargeInCount: 0,
  };
}

/**
 * Splits long assistant text into bounded TTS chunks at sentence boundaries
 * for low-latency local WASM+GGUF synthesis.
 */
export function chunkTextForLocalTts(text: string, maxChunkChars = 180): string[] {
  const cleaned = text.replace(/```[\s\S]*?```/g, " [code block omitted] ").replace(/\s+/g, " ").trim();
  if (!cleaned) {
    return [];
  }
  const sentences = cleaned.split(/(?<=[.!?])\s+/);
  const chunks: string[] = [];
  let current = "";
  for (const sentence of sentences) {
    if (!sentence) continue;
    if (current && current.length + 1 + sentence.length > maxChunkChars) {
      chunks.push(current);
      current = sentence;
    } else {
      current = current ? `${current} ${sentence}` : sentence;
    }
  }
  if (current) {
    chunks.push(current);
  }
  return chunks;
}

export function startTtsSpeaking(
  state: TtsBargeInState,
  utteranceId: string,
  chunks: string[],
): TtsBargeInState {
  return {
    ...state,
    phase: chunks.length > 0 ? "speaking" : "idle",
    activeUtteranceId: chunks.length > 0 ? utteranceId : null,
    queue: chunks,
  };
}

/**
 * `NG-P1-02`: Immediately halts local TTS playback and clears queued chunks
 * when user speech energy exceeds the barge-in threshold.
 */
export function triggerTtsBargeIn(state: TtsBargeInState): TtsBargeInState {
  if (state.phase !== "speaking") {
    return state;
  }
  return {
    phase: "interrupted",
    activeUtteranceId: null,
    queue: [],
    bargeInCount: state.bargeInCount + 1,
  };
}

/**
 * `NG-P2-E2`: Normalizes PCM samples into bounded `[0, 1]` waveform bar levels.
 */
export function computeWaveformBars(samples: readonly number[], barCount: number): number[] {
  const count = Math.max(1, Math.floor(barCount));
  if (samples.length === 0) {
    return Array.from({ length: count }, () => 0);
  }
  const bucketSize = Math.max(1, Math.floor(samples.length / count));
  const bars: number[] = [];
  for (let i = 0; i < count; i++) {
    const start = i * bucketSize;
    const end = Math.min(samples.length, start + bucketSize);
    if (start >= end) {
      bars.push(0);
      continue;
    }
    let sumSq = 0;
    for (let j = start; j < end; j++) {
      const s = Math.max(-1, Math.min(1, samples[j]));
      sumSq += s * s;
    }
    const rms = Math.sqrt(sumSq / (end - start));
    bars.push(Number(Math.min(1, rms).toFixed(3)));
  }
  return bars;
}

/**
 * `NG-P2-E3`: Normalizes raw OCR lines by collapsing whitespace and dropping
 * empty noise lines.
 */
export function normalizeOcrText(rawOcr: string): string {
  return rawOcr
    .split(/\r?\n/)
    .map((line) => line.replace(/\s+/g, " ").trim())
    .filter((line) => line.length > 0)
    .join("\n");
}
