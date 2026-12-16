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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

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
