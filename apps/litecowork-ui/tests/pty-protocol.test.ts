import assert from "node:assert/strict";
import test from "node:test";
import {
  MAX_PTY_FRAME_BYTES,
  PtyFrameDecoder,
  PtyFrameTag,
  TerminalQueryOwnerArbiter,
  encodePtyFrame,
  extractOsc7501Payloads,
} from "../src/terminal/pty-protocol.ts";

test("PTY frame encoder/decoder roundtrips chunked binary streams matching Rust wire format", () => {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const f1 = encodePtyFrame(PtyFrameTag.Stdout, enc.encode("hello"));
  const f2 = encodePtyFrame(PtyFrameTag.Osc7501, enc.encode('{"state":"ready"}'));

  // Verify exact 4-byte LE length + 1-byte tag header on frame 1
  assert.equal(f1[0], 5);
  assert.equal(f1[1], 0);
  assert.equal(f1[2], 0);
  assert.equal(f1[3], 0);
  assert.equal(f1[4], PtyFrameTag.Stdout);

  const combined = new Uint8Array(f1.byteLength + f2.byteLength);
  combined.set(f1, 0);
  combined.set(f2, f1.byteLength);

  const decoder = new PtyFrameDecoder();
  const frames = [];
  for (let i = 0; i < combined.byteLength; i += 3) {
    frames.push(...decoder.pushBytes(combined.slice(i, i + 3)));
  }

  assert.equal(decoder.bufferedLength(), 0);
  assert.equal(frames.length, 2);
  assert.equal(frames[0].tag, PtyFrameTag.Stdout);
  assert.equal(dec.decode(frames[0].payload), "hello");
  assert.equal(frames[1].tag, PtyFrameTag.Osc7501);
  assert.equal(dec.decode(frames[1].payload), '{"state":"ready"}');
});

test("PTY frame encoder rejects oversized payloads", () => {
  assert.throws(
    () => encodePtyFrame(PtyFrameTag.Stdin, new Uint8Array(MAX_PTY_FRAME_BYTES + 1)),
    RangeError,
  );
});

test("TerminalQueryOwnerArbiter enforces single-owner xterm.js query responses", () => {
  const arbiter = new TerminalQueryOwnerArbiter();
  assert.equal(arbiter.canXtermReply("tab-1"), false);
  arbiter.claimForXterm("tab-1");
  assert.equal(arbiter.canXtermReply("tab-1"), true);
  assert.equal(arbiter.canXtermReply("tab-2"), false);
  arbiter.releaseToDaemon();
  assert.equal(arbiter.canXtermReply("tab-1"), false);
});

test("extractOsc7501Payloads parses BEL and ST terminated semantic frames", () => {
  const raw = 'prefix\x1b]7501;{"event":"prompt"}\x07mid\x1b]7501;done\x1b\\tail';
  assert.deepEqual(extractOsc7501Payloads(raw), ['{"event":"prompt"}', "done"]);
});
