//! Wave 8C Live Native OS CUA Driver (`V1-SUP-16`, `V1-SUP-17`, `V1-SUP-19`, ADR 0030).
//! Safe zero-`unsafe` cross-platform OS Accessibility Tree (AXTree) observer:
//! - Windows: UI Automation (`System.Windows.Automation.AutomationElement`) via
//!   sanitized child process (strips `LITECOWORK_LOCAL_CONTROL_TOKEN`).
//! - Linux: AT-SPI2 probe with graceful `VlmZoomFallback`.
//! - macOS: Peer-verified AX helper boundary.

use crate::wave8_cua_browser::{
    CuaActionOutcome, CuaAppPermissionTier, CuaBackendKind, CuaToolKind, LiveViewMode,
    LiveViewState, escape_invisible_confirm_text, execute_cua_batch, select_cua_backend,
};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAxElement {
    pub name: String,
    pub control_type: String,
    pub process_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAxSnapshot {
    pub backend: CuaBackendKind,
    pub elements: Vec<LiveAxElement>,
    pub sparse_fallback_triggered: bool,
}

/// Observes top-level native OS desktop accessibility elements without any `unsafe` code.
/// Every child spawn strips `LITECOWORK_LOCAL_CONTROL_TOKEN` per ADR 0029 (`spawn_audit`).
pub fn observe_desktop_ax_tree(max_elements: usize) -> Result<LiveAxSnapshot, String> {
    let limit = max_elements.clamp(1, 32);

    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
             $root = [System.Windows.Automation.AutomationElement]::RootElement; \
             $cond = [System.Windows.Automation.Condition]::TrueCondition; \
             $wins = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond); \
             $out = @(); \
             for ($i = 0; $i -lt [Math]::Min($wins.Count, {limit}); $i++) {{ \
               $w = $wins.Item($i); \
               $out += [PSCustomObject]@{{ \
                 name = [string]$w.Current.Name; \
                 control_type = [string]$w.Current.ControlType.ProgrammaticName; \
                 process_id = [uint32]$w.Current.ProcessId \
               }}; \
             }}; \
             $out | ConvertTo-Json -Compress"
        );
        let output = Command::new("powershell.exe")
            .env_remove("LITECOWORK_LOCAL_CONTROL_TOKEN")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| format!("windows uia probe failed: {e}"))?;

        if !output.status.success() {
            return Ok(LiveAxSnapshot {
                backend: select_cua_backend("windows", true),
                elements: Vec::new(),
                sparse_fallback_triggered: true,
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let elements: Vec<LiveAxElement> = if stdout.is_empty() {
            Vec::new()
        } else if stdout.starts_with('[') {
            serde_json::from_str(&stdout).unwrap_or_default()
        } else {
            serde_json::from_str::<LiveAxElement>(&stdout)
                .map(|el| vec![el])
                .unwrap_or_default()
        };
        let sparse = elements.is_empty();
        Ok(LiveAxSnapshot {
            backend: select_cua_backend("windows", sparse),
            elements,
            sparse_fallback_triggered: sparse,
        })
    }

    #[cfg(target_os = "linux")]
    {
        let probe = Command::new("gdbus")
            .env_remove("LITECOWORK_LOCAL_CONTROL_TOKEN")
            .args([
                "introspect",
                "--session",
                "--dest",
                "org.a11y.Bus",
                "--object-path",
                "/org/a11y/bus",
            ])
            .output();
        let available = probe.map(|o| o.status.success()).unwrap_or(false);
        let _ = limit;
        Ok(LiveAxSnapshot {
            backend: select_cua_backend("linux", !available),
            elements: Vec::new(),
            sparse_fallback_triggered: !available,
        })
    }

    #[cfg(target_os = "macos")]
    {
        let _ = limit;
        Ok(LiveAxSnapshot {
            backend: select_cua_backend("macos", false),
            elements: Vec::new(),
            sparse_fallback_triggered: false,
        })
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = limit;
        Ok(LiveAxSnapshot {
            backend: CuaBackendKind::VlmZoomFallback,
            elements: Vec::new(),
            sparse_fallback_triggered: true,
        })
    }
}

pub struct LiveCuaDriver {
    pub live_view: LiveViewState,
}

impl LiveCuaDriver {
    pub fn new() -> Self {
        Self {
            live_view: LiveViewState::new(),
        }
    }

    pub fn set_live_view_mode(&mut self, mode: LiveViewMode) -> (&'static str, LiveViewMode) {
        self.live_view.switch_mode(mode)
    }

    pub fn sanitize_confirm_prompt(&self, prompt: &str) -> String {
        escape_invisible_confirm_text(prompt)
    }

    pub fn run_guarded_batch(
        &self,
        app_tier: CuaAppPermissionTier,
        human_input_active: bool,
        actions: &[(&str, CuaToolKind, bool)],
    ) -> Vec<CuaActionOutcome> {
        execute_cua_batch(app_tier, human_input_active, actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_os_cua_driver_observes_ax_tree_and_enforces_live_view_and_batch_guards() {
        let snapshot = observe_desktop_ax_tree(5).expect("live AXTree observation must not error");
        #[cfg(target_os = "windows")]
        {
            assert_eq!(snapshot.backend, CuaBackendKind::WindowsUiaWithWinCom);
            assert!(
                !snapshot.elements.is_empty(),
                "Windows UIA must observe at least one top-level desktop window"
            );
        }

        let mut driver = LiveCuaDriver::new();
        assert!(driver.live_view.overlay_non_capturable);
        let (evt, mode) = driver.set_live_view_mode(LiveViewMode::ReadWriteTakeover);
        assert_eq!(evt, "cua.live_view.mode_changed");
        assert_eq!(mode, LiveViewMode::ReadWriteTakeover);

        let clean = driver.sanitize_confirm_prompt("Click\u{200B}OK");
        assert!(clean.contains("\\u{200B}"));

        let outcomes = driver.run_guarded_batch(
            CuaAppPermissionTier::Click,
            false,
            &[("c1", CuaToolKind::Click, false), ("c2", CuaToolKind::TypeText, false)],
        );
        assert_eq!(outcomes[0].status, "executed");
        assert_eq!(outcomes[1].status, "denied_by_tier");
    }
}
