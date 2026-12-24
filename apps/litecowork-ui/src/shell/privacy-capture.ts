import { invoke } from "@tauri-apps/api/core";

export interface PrivacyCaptureResult {
  enabled: boolean;
  applied: boolean;
}

/**
 * Toggle OS-level window capture protection (`WDA_EXCLUDEFROMCAPTURE` on Windows,
 * `NSWindowSharingNone` on macOS) via Tauri's `set_content_protected` command.
 */
export async function setPrivacyCaptureProtection(
  enabled: boolean,
  invoker?: (cmd: string, args: { enabled: boolean }) => Promise<unknown>,
): Promise<PrivacyCaptureResult> {
  try {
    if (invoker) {
      await invoker("set_privacy_capture_protection", { enabled });
    } else {
      await invoke("set_privacy_capture_protection", { enabled });
    }
    return { enabled, applied: true };
  } catch {
    return { enabled, applied: false };
  }
}
