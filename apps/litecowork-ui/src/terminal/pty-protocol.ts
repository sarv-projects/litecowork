/**
 * Phase C3 Frontend PTY Wire Protocol, `xterm.js` `queryResponseOwner` arbitration,
 * and `OSC 7501` semantic frame parser.
 *
 * Wire format (matches `apps/litecoworkd/src/pty_holder.rs`):
 *   `[4-byte LE payload_len][1-byte tag][payload bytes]`
 */

export const PTY_FRAME_HEADER_LEN = 5;
export const MAX_PTY_FRAME_BYTES = 1024 * 1024;

export const PtyFrameTag = {
  Stdin: 0x01,
  Stdout: 0x02,
  Resize: 0x03,
  Signal: 0x04,
  Osc7501: 0x05,
  Heartbeat: 0x06,
  Exit: 0x07,
} as const;

export type PtyFrameTagValue = (typeof PtyFrameTag)[keyof typeof PtyFrameTag];

export interface PtyFrame {
  tag: PtyFrameTagValue;
  payload: Uint8Array;
}

const VALID_TAGS = new Set<number>(Object.values(PtyFrameTag));

export function encodePtyFrame(tag: PtyFrameTagValue, payload: Uint8Array): Uint8Array {
  if (payload.byteLength > MAX_PTY_FRAME_BYTES) {
    throw new RangeError(`PTY frame payload ${payload.byteLength} exceeds max ${MAX_PTY_FRAME_BYTES}`);
  }
  const frame = new Uint8Array(PTY_FRAME_HEADER_LEN + payload.byteLength);
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  view.setUint32(0, payload.byteLength, true);
  frame[4] = tag;
  frame.set(payload, PTY_FRAME_HEADER_LEN);
  return frame;
}

export class PtyFrameDecoder {
  private buffer: Uint8Array = new Uint8Array(0);

  pushBytes(chunk: Uint8Array): PtyFrame[] {
    if (chunk.byteLength === 0) {
      return [];
    }
    const merged = new Uint8Array(this.buffer.byteLength + chunk.byteLength);
    merged.set(this.buffer, 0);
    merged.set(chunk, this.buffer.byteLength);
    this.buffer = merged;

    const frames: PtyFrame[] = [];
    let offset = 0;
    while (this.buffer.byteLength - offset >= PTY_FRAME_HEADER_LEN) {
      const view = new DataView(
        this.buffer.buffer,
        this.buffer.byteOffset + offset,
        PTY_FRAME_HEADER_LEN,
      );
      const payloadLen = view.getUint32(0, true);
      if (payloadLen > MAX_PTY_FRAME_BYTES) {
        this.buffer = new Uint8Array(0);
        throw new RangeError(`PTY frame length ${payloadLen} exceeds max ${MAX_PTY_FRAME_BYTES}`);
      }
      const tagByte = this.buffer[offset + 4];
      if (!VALID_TAGS.has(tagByte)) {
        this.buffer = new Uint8Array(0);
        throw new Error(`Unknown PTY frame tag: 0x${tagByte.toString(16)}`);
      }
      const totalLen = PTY_FRAME_HEADER_LEN + payloadLen;
      if (this.buffer.byteLength - offset < totalLen) {
        break;
      }
      const payload = this.buffer.slice(offset + PTY_FRAME_HEADER_LEN, offset + totalLen);
      frames.push({ tag: tagByte as PtyFrameTagValue, payload });
      offset += totalLen;
    }
    if (offset > 0) {
      this.buffer = this.buffer.slice(offset);
    }
    return frames;
  }

  bufferedLength(): number {
    return this.buffer.byteLength;
  }
}

export type QueryResponseOwner =
  | { kind: "daemon_startup" }
  | { kind: "xterm_renderer"; clientId: string };

/**
 * Coordinates single-owner terminal query replies so `xterm.js` never double-answers
 * `DA1`/`DA2`/`DSR`/`OSC 10-11` queries already handled during the daemon's 100ms startup scan.
 */
export class TerminalQueryOwnerArbiter {
  private owner: QueryResponseOwner = { kind: "daemon_startup" };

  currentOwner(): QueryResponseOwner {
    return this.owner;
  }

  claimForXterm(clientId: string): void {
    this.owner = { kind: "xterm_renderer", clientId };
  }

  releaseToDaemon(): void {
    this.owner = { kind: "daemon_startup" };
  }

  canXtermReply(clientId: string): boolean {
    return this.owner.kind === "xterm_renderer" && this.owner.clientId === clientId;
  }
}

/**
 * Extract all `OSC 7501` semantic payloads (`ESC ] 7501 ; <payload> (BEL | ESC \)`)
 * from terminal text without consuming unrelated VT output.
 */
export function extractOsc7501Payloads(text: string): string[] {
  const prefix = "\x1b]7501;";
  const results: string[] = [];
  let cursor = 0;
  while (cursor < text.length) {
    const start = text.indexOf(prefix, cursor);
    if (start === -1) {
      break;
    }
    const bodyStart = start + prefix.length;
    const belIdx = text.indexOf("\x07", bodyStart);
    const stIdx = text.indexOf("\x1b\\", bodyStart);
    let endIdx = -1;
    let termLen = 0;
    if (belIdx !== -1 && (stIdx === -1 || belIdx < stIdx)) {
      endIdx = belIdx;
      termLen = 1;
    } else if (stIdx !== -1) {
      endIdx = stIdx;
      termLen = 2;
    } else {
      break;
    }
    results.push(text.slice(bodyStart, endIdx));
    cursor = endIdx + termLen;
  }
  return results;
}
