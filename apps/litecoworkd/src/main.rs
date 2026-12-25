mod agent_credentials_operator;
mod agents;
mod attempt_process_scope;
mod backup_operator;
mod brokered_http;
mod context_attachment_service;
#[allow(dead_code)]
mod connection_secret_broker;
#[allow(dead_code)]
mod connection_service;
#[allow(dead_code)]
mod capability_broker;
// Closed FileReplacementTarget proposal builder for mediated file writes.
// Compiled but not wired: TaskAttemptService mounts it in later 005-T08 slices.
#[allow(dead_code)]
mod task_file_proposal;
#[allow(dead_code)]
mod task_attempt_service;
mod conversation_purge_worker;
mod task_control_service;
mod task_effect_reconciler;
#[allow(dead_code)]
mod pty_holder;
#[allow(dead_code)]
mod redaction;
#[allow(dead_code)]
mod resource_lock_pool;
#[allow(dead_code)]
mod sealed_secrets;
#[allow(dead_code)]
mod secret_exec;
#[allow(dead_code)]
mod security_hardening;
#[allow(dead_code)]
mod shell_ast_guard;
#[allow(dead_code)]
mod skill_trust_gate;
#[allow(dead_code)]
mod watch_brief;
#[allow(dead_code)]
mod wave5_controls;
#[allow(dead_code)]
mod autopilot_eval;
#[allow(dead_code)]
mod mcp_ui_gateway;
#[allow(dead_code)]
mod platform_mesh;
#[allow(dead_code)]
mod quota_model_ladder;
#[allow(dead_code)]
mod relay_handoff;
#[allow(dead_code)]
mod review_checkpoints;
#[allow(dead_code)]
mod worktree_checkpoint;
#[allow(dead_code)]
mod wave8_runtime;
#[allow(dead_code)]
mod wave8_security;
#[allow(dead_code)]
mod wave8_cua_browser;
#[allow(dead_code)]
mod wave8_autonomy;
#[allow(dead_code)]
mod wave8_live_services;
#[allow(dead_code)]
mod wave8_live_cua;
#[allow(dead_code)]
mod wave8_live_cdp;
// Browser input control and profile/consent policy. Compiled but not wired: no
// Operator route, provider, or Chrome process is connected yet.
#[allow(dead_code)]
mod browser_consent;
#[allow(dead_code)]
mod browser_control_service;
// Action batches, deadline preflight, and warm Environment holds. Compiled but not
// wired: no Operator route or provider dispatch consumes these decisions yet.
#[allow(dead_code)]
mod environment_action_batch;
// Desktop computer use and opt-in observation policy.
#[allow(dead_code)]
mod environment_computer_use;
// Runtime-local isolation evidence for Task-scoped Environments. It is compiled but
// not wired into Task admission: the planning isolation gate stays closed until a
// qualified provider produces an attestation for the current Runtime incarnation.
#[allow(dead_code)]
mod environment_isolation;
mod plan_proposal_store;
// Durable TASK_SHARED Environment create → READY for Attempt admission prep.
// Does not start Bubblewrap or write IsolationAttestation by itself.
#[allow(dead_code)]
mod environment_task_prep;
// Office, data, and research capability qualification rules.
#[allow(dead_code)]
mod environment_office_qualification;
// Environment provider capability, budget admission, and lifecycle guards.
#[allow(dead_code)]
mod environment_provider;
// Linux Bubblewrap request mapping. This prepares an OS launch plan but does not by
// itself provision, attest, admit, or dispatch a Task Attempt.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
mod linux_environment_provider;
#[allow(dead_code)]
mod windows_environment_provider;
#[allow(dead_code)]
mod workbench_providers;
mod local_filesystem;
#[allow(dead_code)]
mod mcp_bridge;
mod operator;
#[cfg_attr(not(test), allow(dead_code))]
mod power_assertion;
mod presentation_binder;
mod runtime;
mod runtime_stop_operator;
mod transient_frames;
mod workspace_root_cleanup_worker;
// The evaluator is intentionally compiled but not wired until the atomic
// CapabilityBroker admission transaction and audit persistence exist.
#[allow(dead_code)]
mod trust;

use std::{path::PathBuf, process::ExitCode};

const HELP: &str = "litecoworkd — LiteCowork local Runtime\n\nUSAGE:\n    litecoworkd [--help | --version]\n    litecoworkd run --data-dir <private-directory>\n    litecoworkd status --data-dir <private-directory>\n    litecoworkd self-test-state-directory\n    litecoworkd backup <create|verify|restore|upgrade-check> [options]\n\n`run` starts the local daemon, acquires the single-instance lock, opens durable storage,\nand serves the local Operator API over OS-authenticated local IPC on supported platforms.\nWorkspace creation is idempotent per local Principal and request key. A configured native Conversation adapter may dispatch a normal Conversation turn; this is separate from managed Task execution. Runtime READY reports startup and recovery health only. Task planning, Attempt admission, mediated Effect execution and completion verification are not available in this build, so a READY Runtime does not imply that Tasks can execute. The Runtime is DEGRADED only when a startup or recovery blocker is present. SIGINT/SIGTERM are process-supervisor shutdown signals; the authenticated Operator stop route (POST /v1/runtime-lifecycle/stop) enters the same bounded drain after its preview gate passes.\n\n`self-test-state-directory` creates a temporary directory and file, checks their local privacy controls, removes them, and prints only boolean results. It never reads or changes the configured Runtime data directory.\n\n`backup` is the local recovery surface. Run `litecoworkd backup --help` for its options. A backup\ncontainer is encrypted with an operator supplied passphrase; the passphrase is never written to the\narchive, to the archive name, or to a log line.\n";

/// Installs a dual-write synchronous panic hook (Phase A4) that flushes crash
/// diagnostics to both stderr and a synchronous on-disk panic log before exit,
/// preventing silent `0xc0000409` / abort log drops on Windows.
fn install_dual_write_panic_hook(panic_log_path: Option<PathBuf>) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write as _;
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        let backtrace = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "[litecoworkd panic] pid={} location={} message={}\n{}\n",
            std::process::id(),
            location,
            payload,
            backtrace
        );
        let _ = std::io::stderr().write_all(report.as_bytes());
        let _ = std::io::stderr().flush();
        let target_path = panic_log_path
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("litecoworkd-panic.log"));
        if let Some(parent) = target_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&target_path)
        {
            let _ = file.write_all(report.as_bytes());
            let _ = file.sync_all();
        }
        default_hook(info);
    }));
}

fn main() -> ExitCode {
    // V1-SUP-11 (ADR 0029): Pop the local-control bootstrap token from process
    // environ once at daemon boot before router init or any child spawn.
    let _local_control_cap =
        wave8_security::LocalControlCapability::capture_from_process_env(
            "LITECOWORK_LOCAL_CONTROL_TOKEN",
        );
    let args: Vec<String> = std::env::args().skip(1).collect();
    let panic_log_path = args
        .windows(2)
        .find(|w| w[0] == "--data-dir")
        .map(|w| PathBuf::from(&w[1]).join("logs").join("litecoworkd-panic.log"));
    install_dual_write_panic_hook(panic_log_path);

    if args.is_empty() || args.as_slice() == ["--help"] || args.as_slice() == ["-h"] {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args.as_slice() == ["--version"] || args.as_slice() == ["-V"] {
        println!("litecoworkd {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    match args.as_slice() {
        [command] if command == "self-test-state-directory" => {
            let (directory_private, state_file_private) =
                runtime::self_test_state_directory_security().unwrap_or((false, false));
            println!(
                "{}",
                serde_json::json!({
                    "state_directory_private": directory_private,
                    "state_file_private": state_file_private,
                })
            );
            if directory_private && state_file_private {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        [command, rest @ ..] if command == "backup" => backup_operator::run(rest),
        [command, rest @ ..] if command == "mcp-bridge" => mcp_bridge::run_cli(rest),
        [command, option, value]
            if (command == "run" || command == "status") && option == "--data-dir" =>
        {
            let data_dir = PathBuf::from(value.as_str());
            let result = if command == "run" {
                runtime::run(&data_dir)
            } else {
                runtime::print_status(&data_dir)
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("litecoworkd: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("error: unsupported arguments.");
            eprintln!("Run 'litecoworkd --help' for usage.");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod help_contract_tests {
    use super::HELP;

    #[test]
    fn help_separates_runtime_health_from_task_execution_readiness() {
        assert!(HELP.contains("Runtime READY reports startup and recovery health only"));
        assert!(HELP.contains("Task planning, Attempt admission"));
        assert!(HELP.contains("A configured native Conversation adapter may dispatch"));
        assert!(!HELP.contains("does not launch agents"));
        assert!(!HELP.contains("Runtime remains DEGRADED until Task recovery"));
        assert!(HELP.contains("self-test-state-directory"));
        assert!(HELP.contains("never reads or changes the configured Runtime data directory"));
    }
}
