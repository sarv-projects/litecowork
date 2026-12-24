//! Phase C3 Detached Rust PTY-Holder Protocol & Windows ConPTY Startup Hardening:
//! 1. Framed binary wire protocol `[4-byte LE len][1-byte tag][payload]` with strict
//!    frame-size bounds and streaming incremental decoder.
//! 2. Bundled `conpty.dll` + `OpenConsole.exe` co-located pair resolver with explicit
//!    system fallback (never loads a half-paired DLL/host).
//! 3. `StartupVtScanner` (`100 ms` startup window) detecting terminal queries (`DA1`,
//!    `DA2`, `DSR/CPR`, `OSC 10/11`) and `OSC 7501` semantic frames.
//! 4. Single-owner `QueryResponseOwner` arbitration between daemon startup and `xterm.js`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const PTY_FRAME_HEADER_LEN: usize = 5;
pub(crate) const MAX_PTY_FRAME_BYTES: usize = 1024 * 1024; // 1 MiB hard cap
pub(crate) const STARTUP_VT_SCAN_WINDOW: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub(crate) enum PtyFrameTag {
    Stdin = 0x01,
    Stdout = 0x02,
    Resize = 0x03,
    Signal = 0x04,
    Osc7501 = 0x05,
    Heartbeat = 0x06,
    Exit = 0x07,
}

impl PtyFrameTag {
    pub(crate) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Stdin),
            0x02 => Some(Self::Stdout),
            0x03 => Some(Self::Resize),
            0x04 => Some(Self::Signal),
            0x05 => Some(Self::Osc7501),
            0x06 => Some(Self::Heartbeat),
            0x07 => Some(Self::Exit),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PtyFrame {
    pub tag: PtyFrameTag,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PtyFrameError {
    PayloadTooLarge { len: usize, max: usize },
    UnknownTag(u8),
}

/// Encode a single PTY frame as `[4-byte LE payload_len][1-byte tag][payload]`.
pub(crate) fn encode_pty_frame(tag: PtyFrameTag, payload: &[u8]) -> Result<Vec<u8>, PtyFrameError> {
    if payload.len() > MAX_PTY_FRAME_BYTES {
        return Err(PtyFrameError::PayloadTooLarge {
            len: payload.len(),
            max: MAX_PTY_FRAME_BYTES,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| PtyFrameError::PayloadTooLarge {
        len: payload.len(),
        max: MAX_PTY_FRAME_BYTES,
    })?;
    let mut out = Vec::with_capacity(PTY_FRAME_HEADER_LEN + payload.len());
    out.extend_from_slice(&len_u32.to_le_bytes());
    out.push(tag as u8);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Streaming incremental decoder for `[4-byte LE len][1-byte tag][payload]` frames.
#[derive(Default, Debug)]
pub(crate) struct PtyFrameDecoder {
    buffer: Vec<u8>,
}

impl PtyFrameDecoder {
    pub(crate) fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<PtyFrame>, PtyFrameError> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while self.buffer.len() >= PTY_FRAME_HEADER_LEN {
            let len_bytes = [
                self.buffer[0],
                self.buffer[1],
                self.buffer[2],
                self.buffer[3],
            ];
            let payload_len = u32::from_le_bytes(len_bytes) as usize;
            if payload_len > MAX_PTY_FRAME_BYTES {
                self.buffer.clear();
                return Err(PtyFrameError::PayloadTooLarge {
                    len: payload_len,
                    max: MAX_PTY_FRAME_BYTES,
                });
            }
            let tag_byte = self.buffer[4];
            let Some(tag) = PtyFrameTag::from_byte(tag_byte) else {
                self.buffer.clear();
                return Err(PtyFrameError::UnknownTag(tag_byte));
            };
            let total_len = PTY_FRAME_HEADER_LEN + payload_len;
            if self.buffer.len() < total_len {
                break;
            }
            let payload = self.buffer[PTY_FRAME_HEADER_LEN..total_len].to_vec();
            self.buffer.drain(0..total_len);
            frames.push(PtyFrame { tag, payload });
        }
        Ok(frames)
    }

    pub(crate) fn buffered_len(&self) -> usize {
        self.buffer.len()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ConPtyResolution {
    BundledPair {
        conpty_dll: PathBuf,
        open_console_exe: PathBuf,
    },
    SystemFallback {
        reason: &'static str,
    },
}

/// Resolve a co-located bundled `conpty.dll` + `OpenConsole.exe` pair from `resource_dir`.
/// Never accepts a partial pair so mismatched ConPTY DLL / host versions cannot corrupt VT state.
pub(crate) fn resolve_bundled_conpty_pair(resource_dir: &Path) -> ConPtyResolution {
    if !resource_dir.is_absolute() {
        return ConPtyResolution::SystemFallback {
            reason: "resource_dir_not_absolute",
        };
    }
    let dll = resource_dir.join("conpty.dll");
    let host = resource_dir.join("OpenConsole.exe");
    match (dll.is_file(), host.is_file()) {
        (true, true) => ConPtyResolution::BundledPair {
            conpty_dll: dll,
            open_console_exe: host,
        },
        (true, false) => ConPtyResolution::SystemFallback {
            reason: "missing_open_console_exe",
        },
        (false, true) => ConPtyResolution::SystemFallback {
            reason: "missing_conpty_dll",
        },
        (false, false) => ConPtyResolution::SystemFallback {
            reason: "bundled_pair_absent",
        },
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TerminalQueryKind {
    PrimaryDeviceAttributes,   // ESC [ c or ESC [ 0 c
    SecondaryDeviceAttributes, // ESC [ > c or ESC [ > 0 c
    CursorPositionReport,      // ESC [ 6 n
    OscForegroundColor,        // ESC ] 10 ; ?
    OscBackgroundColor,        // ESC ] 11 ; ?
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum QueryResponseOwner {
    DaemonStartup,
    XtermRenderer { client_id: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StartupVtScanResult {
    pub queries: Vec<TerminalQueryKind>,
    pub osc_7501_payloads: Vec<String>,
    pub within_startup_window: bool,
}

/// Scans initial PTY stdout during the `100 ms` startup window for terminal queries and
/// `OSC 7501` semantic frames, enforcing single-owner query response arbitration.
#[derive(Clone, Debug)]
pub(crate) struct StartupVtScanner {
    owner: QueryResponseOwner,
    window: Duration,
}

impl Default for StartupVtScanner {
    fn default() -> Self {
        Self {
            owner: QueryResponseOwner::DaemonStartup,
            window: STARTUP_VT_SCAN_WINDOW,
        }
    }
}

impl StartupVtScanner {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn owner(&self) -> &QueryResponseOwner {
        &self.owner
    }

    /// Hand off terminal query response ownership to an attached `xterm.js` renderer.
    pub(crate) fn transfer_to_xterm(&mut self, client_id: impl Into<String>) {
        self.owner = QueryResponseOwner::XtermRenderer {
            client_id: client_id.into(),
        };
    }

    /// Return ownership to the daemon when the renderer detaches.
    pub(crate) fn reclaim_for_daemon(&mut self) {
        self.owner = QueryResponseOwner::DaemonStartup;
    }

    /// Whether the daemon itself is authorized to synthesize a reply for a detected query.
    pub(crate) fn daemon_should_reply(&self, elapsed_since_spawn: Duration) -> bool {
        matches!(self.owner, QueryResponseOwner::DaemonStartup) && elapsed_since_spawn <= self.window
    }

    pub(crate) fn scan_chunk(
        &self,
        chunk: &[u8],
        elapsed_since_spawn: Duration,
    ) -> StartupVtScanResult {
        let within_startup_window = elapsed_since_spawn <= self.window;
        let text = String::from_utf8_lossy(chunk);
        let mut queries = Vec::new();
        if text.contains("\x1b[c") || text.contains("\x1b[0c") {
            queries.push(TerminalQueryKind::PrimaryDeviceAttributes);
        }
        if text.contains("\x1b[>c") || text.contains("\x1b[>0c") {
            queries.push(TerminalQueryKind::SecondaryDeviceAttributes);
        }
        if text.contains("\x1b[6n") {
            queries.push(TerminalQueryKind::CursorPositionReport);
        }
        if text.contains("\x1b]10;?") {
            queries.push(TerminalQueryKind::OscForegroundColor);
        }
        if text.contains("\x1b]11;?") {
            queries.push(TerminalQueryKind::OscBackgroundColor);
        }

        let osc_7501_payloads = extract_osc_7501_payloads(&text);
        StartupVtScanResult {
            queries,
            osc_7501_payloads,
            within_startup_window,
        }
    }
}

/// Extract all `OSC 7501` semantic payloads (`ESC ] 7501 ; <payload> (BEL | ESC \)`) from VT output.
pub(crate) fn extract_osc_7501_payloads(text: &str) -> Vec<String> {
    let prefix = "\x1b]7501;";
    let mut payloads = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = text[cursor..].find(prefix) {
        let body_start = cursor + rel_start + prefix.len();
        let rest = &text[body_start..];
        let bel_pos = rest.find('\x07');
        let st_pos = rest.find("\x1b\\");
        let end_choice = match (bel_pos, st_pos) {
            (Some(b), Some(s)) => {
                if b < s {
                    Some((b, 1))
                } else {
                    Some((s, 2))
                }
            }
            (Some(b), None) => Some((b, 1)),
            (None, Some(s)) => Some((s, 2)),
            (None, None) => None,
        };
        let Some((rel_end, term_len)) = end_choice else {
            break;
        };
        payloads.push(rest[..rel_end].to_owned());
        cursor = body_start + rel_end + term_len;
    }
    payloads
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_frame_roundtrip_and_chunked_streaming_decode() {
        let f1 = encode_pty_frame(PtyFrameTag::Stdout, b"hello").unwrap();
        let f2 = encode_pty_frame(PtyFrameTag::Osc7501, b"{\"state\":\"ready\"}").unwrap();
        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);

        let mut decoder = PtyFrameDecoder::new();
        let mut decoded = Vec::new();
        for chunk in combined.chunks(3) {
            decoded.extend(decoder.push_bytes(chunk).unwrap());
        }
        assert_eq!(decoder.buffered_len(), 0);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].tag, PtyFrameTag::Stdout);
        assert_eq!(decoded[0].payload, b"hello");
        assert_eq!(decoded[1].tag, PtyFrameTag::Osc7501);
        assert_eq!(decoded[1].payload, b"{\"state\":\"ready\"}");
    }

    #[test]
    fn pty_frame_rejects_oversized_and_unknown_tag() {
        let oversized = vec![0u8; MAX_PTY_FRAME_BYTES + 1];
        assert!(matches!(
            encode_pty_frame(PtyFrameTag::Stdin, &oversized),
            Err(PtyFrameError::PayloadTooLarge { .. })
        ));

        let mut decoder = PtyFrameDecoder::new();
        let bad = [1u8, 0, 0, 0, 0xFF, b'a'];
        assert_eq!(decoder.push_bytes(&bad), Err(PtyFrameError::UnknownTag(0xFF)));
    }

    #[test]
    fn bundled_conpty_requires_complete_colocated_pair() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_bundled_conpty_pair(dir.path()),
            ConPtyResolution::SystemFallback {
                reason: "bundled_pair_absent"
            }
        );

        std::fs::write(dir.path().join("conpty.dll"), b"dll").unwrap();
        assert_eq!(
            resolve_bundled_conpty_pair(dir.path()),
            ConPtyResolution::SystemFallback {
                reason: "missing_open_console_exe"
            }
        );

        std::fs::write(dir.path().join("OpenConsole.exe"), b"exe").unwrap();
        assert!(matches!(
            resolve_bundled_conpty_pair(dir.path()),
            ConPtyResolution::BundledPair { .. }
        ));
    }

    #[test]
    fn startup_vt_scanner_detects_queries_osc7501_and_enforces_single_owner() {
        let mut scanner = StartupVtScanner::new();
        assert!(scanner.daemon_should_reply(Duration::from_millis(50)));
        assert!(!scanner.daemon_should_reply(Duration::from_millis(101)));

        let sample = b"\x1b[c\x1b[6n\x1b]11;?\x07\x1b]7501;{\"event\":\"prompt\"}\x07\x1b]7501;done\x1b\\";
        let result = scanner.scan_chunk(sample, Duration::from_millis(20));
        assert!(result.within_startup_window);
        assert_eq!(
            result.queries,
            vec![
                TerminalQueryKind::PrimaryDeviceAttributes,
                TerminalQueryKind::CursorPositionReport,
                TerminalQueryKind::OscBackgroundColor,
            ]
        );
        assert_eq!(
            result.osc_7501_payloads,
            vec!["{\"event\":\"prompt\"}".to_owned(), "done".to_owned()]
        );

        scanner.transfer_to_xterm("xterm-tab-1");
        assert!(!scanner.daemon_should_reply(Duration::from_millis(20)));
        scanner.reclaim_for_daemon();
        assert!(scanner.daemon_should_reply(Duration::from_millis(20)));
    }
}
