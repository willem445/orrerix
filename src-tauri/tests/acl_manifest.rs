//! ACL coherence + denial tests (#363).
//!
//! This is the CI guard the #363 plan calls "the single most important
//! deliverable": the app manifest flip (`build.rs`) makes every command
//! without an explicit grant silently unreachable for every window,
//! including `main`. These tests turn that silent failure into a red test:
//!
//!   - `generate_handler_matches_app_commands` / `app_commands_len_is_<N>`:
//!     `src/lib.rs`'s `generate_handler!` and `command_manifest::APP_COMMANDS`
//!     are the two hand-maintained lists this migration depends on staying
//!     identical; this diffs them directly out of the `lib.rs` source rather
//!     than trusting a hand count.
//!   - `main_has_all_<N>_and_zero_permission_denies_dangerous_spread`: builds
//!     a real (headless) `tauri::test` mock app using the app's *actual*
//!     `capabilities/`/`permissions/` on disk (via the same `generate_context!`
//!     `build.rs` already feeds — not a reimplementation of ACL resolution),
//!     invokes all `<N>` commands against the `main` window label, and invokes
//!     a representative dangerous spread + a benign control against the
//!     `plugin-zero-template` window label (see
//!     `capabilities/plugin-zero-template.json`). This is both the coherence
//!     test's A2 (every command reachable to main) and the plan's B
//!     (zero-permission denial), proven against the real resolver.
//!
//! Red-before-green (cited in the PR): dropping `orch_grant_merge` from
//! `permissions/sets/orch-control.toml` makes
//! `main_has_all_<N>_and_zero_permission_denies_dangerous_spread` fail with
//! `main is missing a grant for: ["orch_grant_merge"]`.

// Stub commands: same bare identifiers as the real commands in
// `src/command_manifest.rs` / `src/lib.rs`'s `generate_handler!`, but
// zero-arg no-ops — this file never touches real state or has side effects
// (no PTYs spawned, no git/gh/orchestration calls). It only exercises ACL
// *resolution* for each command name, which depends solely on the name
// matching a grant, not on the real function's signature or body.
macro_rules! stub_commands {
    ($($name:ident),+ $(,)?) => {
        $(
            #[tauri::command]
            fn $name() {}
        )+

        const STUB_COMMAND_NAMES: &[&str] = &[$(stringify!($name)),+];

        fn build_app() -> tauri::App<tauri::test::MockRuntime> {
            tauri::test::mock_builder()
                .invoke_handler(tauri::generate_handler![$($name),+])
                .build(tauri::generate_context!())
                .expect("failed to build mock app from the real capabilities/permissions")
        }
    };
}

stub_commands!(
    spawn_pty, pty_backend_info, write_pty, resize_pty, kill_pty, dir_info, change_dir,
    discover_git_bash, discover_ssh,
    ssh_add_identity,
    ssh_test_connection,
    run_machine_command,
    remote_probe_open, remote_probe_request, remote_probe_close,
    remote_xfer_start, remote_xfer_cancel, remote_xfer_home,
    list_sessions, record_copilot_launch_posture, record_claude_launch_posture,
    git_repo_root, git_log, git_status, git_diff, git_commit_files, git_stage, git_unstage, git_commit,
    git_checkout, git_discard, git_worktree_add, git_worktree_list, git_fetch, git_push, git_pull, git_tag,
    git_branch_create, git_cherry_pick, git_revert, git_merge, git_rebase, git_branches,
    gh_auth_status, gh_label_vocabulary, gh_issue_list, gh_issue_create, gh_issue_set_labels, gh_issue_view, gh_issue_comment,
    gh_pr_list, gh_pr_view, gh_pr_comment, gh_activity,
    git_watch, git_unwatch,
    agent_autopilot_flags, agent_cli_knobs, create_orchestration, promote_to_orchestrator, bind_agent,
    orch_agent_renamed, orch_session_roles, orch_list_recorded, orch_answer_pane_ui,
    todo_snapshot, todo_apply,
    resume_orch_session, orch_tasks, orch_audit, orch_usage_series, orch_merge_queue, orch_steer, orch_save_attachment, orch_upsert_task,
    orch_delete_task, orch_delete_done_tasks, orch_clear_done_tasks, orch_restore_cleared_tasks,
    orch_delete_tasks, orch_reorder_tasks, orch_open_ref,
    orch_approve_task, orch_approve_tasks, orch_grant_merge, orch_grant_release, orch_request_changes, orch_start_task,
    orch_proceed_task, orch_pause_group, orch_resume_group, orch_group_paused, orch_ack_attention,
    orch_ack_attention_pty, orch_dismiss_stranded, orch_notify_enabled, orch_set_notify, orch_spawn_expanded,
    orch_set_spawn_expanded, orch_set_max_agents, orch_set_autonomous, orch_set_auto_merge,
    orch_set_auto_release, orch_set_full_autonomy, orch_set_dangerous_mode, orch_set_autonomy_budget, orch_set_idle_tick_minutes,
    orch_set_idle_activity_floor, orch_set_compact_nudge_minutes, orch_request_compact, orch_set_compact_nudge_roles,
    orch_set_compact_nudge_min_context_percent,
    orch_set_compact_context_threshold, orch_autonomy, orch_group_usage, orch_group_summary,
    orch_group_view, orch_strip_view,
    orch_workflow_preview, orch_workflow_list, orch_set_advanced_orchestrator, orch_workflow_status, orch_group_watches, orch_lock_state,
    orch_workflow_switch_preview, orch_apply_workflow,
    orch_mailbox_status, orch_questions_list, orch_question_answer, orch_question_dismiss,
    orch_needs_you_list, orch_needs_you_resolve, orch_needs_you_dismiss, orch_needs_you_clear,
    orch_end_group, orch_channel_connect,
    orch_channel_disconnect, orch_channel_list, orch_channel_for_pane, orch_channel_set_sender,
    orch_solo_prepare, orch_solo_bind, orch_confirm_solo_copilot_autopilot, orch_solo_adopt,
    orch_human_pane_session,
    orch_fork_agent, orch_fork_solo_result, orch_solo_fork_deliver,
    orch_lead_prepare, orch_lead_bind,
    orch_quick_start, orch_quick_status, orch_quick_control, orch_quick_list,
    probe_agent_cli,
    list_cli_models,
    open_in_editor,
    ft_list_dir, ft_read_file, ft_write_file, ft_search_start, ft_search_cancel, ft_files_start, ft_replace,
    fm_list, fm_new_folder, fm_new_file, fm_rename, fm_delete_start, fm_capabilities, fm_open, fm_open_with,
    fm_reveal,
    fm_hash_start,
    admit_root,
    take_startup_notice,
    liveness_stamp,
    load_ui_tabs, save_ui_tabs, load_settings, save_settings, load_ssh_profiles, save_ssh_profiles,
    load_quick_presets, save_quick_presets,
    load_board_prefs, save_board_prefs, load_session_log, save_session_log,
    voice_start, voice_stop, voice_cancel,
    agy_plugin_status, agy_hook_read,
);

// Tauri's "local origin" custom-protocol scheme differs by platform (WebView2
// needs an http(s) scheme, WKWebView/webkit2gtk accept a bare custom scheme):
// `http://tauri.localhost` on Windows/Android, `tauri://localhost` elsewhere
// (see `Webview::is_local_url` upstream). Using the Windows-only form here
// made every invoke resolve as a *remote* origin on Linux/macOS, which
// denies every command regardless of any grant — caught by CI (#363).
#[cfg(any(windows, target_os = "android"))]
const LOCAL_ORIGIN_URL: &str = "http://tauri.localhost";
#[cfg(not(any(windows, target_os = "android")))]
const LOCAL_ORIGIN_URL: &str = "tauri://localhost";

fn invoke(
    webview: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    cmd: &str,
) -> Result<tauri::ipc::InvokeResponseBody, serde_json::Value> {
    tauri::test::get_ipc_response(
        webview,
        tauri::webview::InvokeRequest {
            cmd: cmd.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: LOCAL_ORIGIN_URL.parse().unwrap(),
            body: tauri::ipc::InvokeBody::default(),
            headers: Default::default(),
            invoke_key: tauri::test::INVOKE_KEY.to_string(),
        },
    )
}

/// Parses the bare command names out of `tauri::generate_handler![...]` in
/// `src/lib.rs` — the actual registration list, not a hand transcription of
/// it — so this test fails if a command is added/removed there without a
/// matching update to `command_manifest::APP_COMMANDS`.
fn parse_generate_handler_commands() -> Vec<String> {
    let lib_rs_path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
    let src = std::fs::read_to_string(lib_rs_path).expect("read src/lib.rs");
    let marker = "tauri::generate_handler![";
    let start = src
        .find(marker)
        .expect("tauri::generate_handler![ not found in src/lib.rs — did it move or get renamed?")
        + marker.len();
    let rest = &src[start..];
    let end = rest
        .find(']')
        .expect("no closing ] found for generate_handler! in src/lib.rs");
    rest[..end]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.rsplit("::").next().unwrap().to_string())
        .collect()
}

#[test]
fn generate_handler_matches_app_commands() {
    let mut from_lib = parse_generate_handler_commands();
    let mut from_const: Vec<String> = loomux_lib::command_manifest::APP_COMMANDS
        .iter()
        .map(|s| s.to_string())
        .collect();
    from_lib.sort();
    from_const.sort();
    assert_eq!(
        from_lib, from_const,
        "src/lib.rs's generate_handler! and command_manifest::APP_COMMANDS have diverged (#363) — \
         every command registered in one must be listed in the other, or it silently loses (or \
         never gets) its ACL grant"
    );
}

#[test]
fn app_commands_len_is_194() {
    assert_eq!(
        loomux_lib::command_manifest::APP_COMMANDS.len(),
        194,
        "APP_COMMANDS drifted from the expected count of 194 (120 per the #363 plan's audited \
         count, +1 for orch_confirm_solo_copilot_autopilot added in #364, +2 for \
         orch_set_advanced_orchestrator/orch_workflow_status added in #316/#355, +3 for \
         orch_set_compact_nudge_minutes/orch_set_compact_nudge_roles/ \
         orch_set_compact_context_threshold added in #287/#328/#329, +2 for \
         load_settings/save_settings added in #370, +1 for \
         orch_set_compact_nudge_min_context_percent — the min-context floor added by a benchtest \
         finding on #405/#332, +1 for record_copilot_launch_posture added in #456, +1 for \
         record_claude_launch_posture added in #457, +1 for orch_approve_tasks — bulk board \
         approvals added in #507, +1 for gh_activity — issue/PR lifecycle \
         timestamps for the progress-timeline view added in #608, +1 for orch_merge_queue — the \
         read-only merge-queue view added in #581 slice F, +1 for agent_cli_knobs — the per-CLI \
         model-knob capability query added in #687, +1 for orch_dismiss_stranded — the explicit \
         stuck-prompt chip dismiss added in #825, +1 for promote_to_orchestrator — promoting a \
         standalone pane to the orchestrator of a group, added in #407, +1 for orch_lock_state — \
         the lock-resource chrome read added in #858, +2 for \
         load_ssh_profiles/save_ssh_profiles — the SSH connection-profile store added in #887, \
         +1 for discover_ssh — the local OpenSSH-client resolution probe an SSH pane launches \
         through, added in #887 slice S3, +2 for orch_questions_list/orch_question_answer — the \
         trusted read and answer surfaces onto the human-question registry added in #946 slice \
         Q1, +1 for list_cli_models — the list-models lookup added in #993 and made a pure \
         read of the startup sweep's memo in #1020, \
         +1 for orch_set_full_autonomy — the full-autonomy toggle added in #778, +1 for \
         gh_label_vocabulary — the repo-resolved intake label vocabulary the issues view asks \
         for instead of hardcoding, added in #778 review round 1, +1 for admit_root — the \
         trusted local webview's declaration of a filesystem root, added in #1042 slice B, \
         +2 for orch_clear_done_tasks/orch_restore_cleared_tasks — the human board's \
         non-destructive clear-completed archive and its undo, added in #1152, \
         +3 for orch_needs_you_list/orch_needs_you_resolve/orch_needs_you_clear — the trusted \
         read, human close-out and clear-completed surfaces onto the needs-you item registry \
         added in #1151 slice A, +1 for orch_mailbox_status — the manager mailbox's unread count, \
         read by the pane chip, added in #1161 slice M2, +2 for \
         load_board_prefs/save_board_prefs — the durable task-board view store (collapse state \
         and filters, per group) added in #1270, +1 for orch_list_recorded — the recorded-orchestration \
         list the session browser's Orchestrations section reads, added in #1563, \
         +1 for liveness_stamp — the webview's half of the liveness heartbeat, added in \
         #1601 Phase 0.4, +2 for orch_group_view/orch_strip_view — the published-snapshot \
         reads that replaced the group view's ten-invoke poll batch and the tab strip's \
         per-group-bound-tab sweep, added in #1608, \
         +2 for orch_question_dismiss/orch_needs_you_dismiss — the human's \
         no-longer-relevant close-out on each registry, added in #2137, \
         +2 for load_session_log/save_session_log — orrerix's own sessions log (the pane name \
         and the human's notes, per harness session) added in #2116, \
         +1 for ssh_add_identity — loading a passphrase-protected key into the user's own \
         ssh-agent once, through a hidden ConPTY driving the user's own ssh-add, so an SSH \
         pane connects without a per-pane passphrase prompt, added in #2368 slice A, \
         +1 for orch_workflow_list — the repo's named-workflow listing the launcher picker and \
         the group header read, added in #1689 slice A, +2 for \
         orch_workflow_switch_preview/orch_apply_workflow — the confirmation payload and the \
         consent-preserving live roster switch behind it, added in #1689 slice B, \
         +2 for orch_lead_prepare/orch_lead_bind — the launch path for a lead pane (the \
         orrerix-subagents toggle: mint the group and its MCP flags before the pane boots, \
         then bind the pty and type the lead's kickoff), added in #2519 slice B, \
         +1 for orch_usage_series - the persisted usage time series the token time-plot \
         reads, added in #2011 slice B) — \
         +1 for orch_answer_pane_ui — the one trusted door that settles a \
         structured pane's extension-UI dialog, added in #2850 S3b, \
         +2 for todo_snapshot/todo_apply — the read and the single-op write onto the \
         human's To-Do store, added in #3263 slice S3, +2 for orch_fork_agent/orch_fork_solo_result \
         — the human's fork of a delegate's session into a new agent pane, and the frontend's \
         ack for a lead's self-fork, added in #3318 F2, +1 for orch_request_compact — the \
         cache-age chip's human Compact now, added in #3407, +3 for \
         orch_quick_start/orch_quick_status/orch_quick_control — the quick task's start, its \
         status read and its one control door, added in #3679, +2 for \
         load_quick_presets/save_quick_presets — the quick task's saved instruction presets, \
         a user-level store beside the SSH profiles, added in #3679, +1 for \
         orch_quick_list — the launcher's list of quick runs that have not ended, the way to \
         resume or stop one that no pane is left for, added in #3679, +1 for \
         orch_human_pane_session — the session id a solo or lead pane learns after it is \
         registered, so its cache-age chip can read its transcript, added in #3831, +1 for \
         orch_solo_fork_deliver — typing copilot's /fork into a just-opened Solo fork pane, \
         added in #3898 — \
         +2 for agy_plugin_status/agy_hook_read — the install line and the hook record reader of the Antigravity hook plugin, added in #3919, \
         +1 for ssh_test_connection — the Remote machines dialog's non-interactive connection test, added in #3950, \
         +1 for run_machine_command — the runner of a machine's start, stop, status and resolve-host commands, added in #3952, \
         +3 for remote_probe_open/remote_probe_request/remote_probe_close — the open, read and close of a machine's background ssh session behind the folder browser, the branch chip and session-id discovery, added in #3953, \
         +3 for remote_xfer_start/remote_xfer_cancel/remote_xfer_home — the start and the cancel of a file transfer to or from a machine, and the home folder of this PC for the local panel of the transfer view, added in #3962 — \
         if this is an intentional addition/removal, update this tripwire's count too"
    );
}

#[test]
fn main_has_all_194_and_zero_permission_denies_dangerous_spread() {
    // Catches drift in *this test file* before it can mask a real gap: the
    // stub list above must match APP_COMMANDS exactly.
    let mut stub_names: Vec<&str> = STUB_COMMAND_NAMES.to_vec();
    let mut app_commands: Vec<&str> = loomux_lib::command_manifest::APP_COMMANDS.to_vec();
    stub_names.sort();
    app_commands.sort();
    assert_eq!(
        stub_names, app_commands,
        "tests/acl_manifest.rs's stub_commands! list has drifted from command_manifest::APP_COMMANDS \
         — update the stub_commands! invocation in this file to match"
    );

    let app = build_app();
    let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("failed to build the 'main' mock webview");
    // Bound to capabilities/plugin-zero-template.json ("permissions": []) —
    // the #360 Slice C template; see that file's doc comment.
    let plugin = tauri::WebviewWindowBuilder::new(&app, "plugin-zero-template", Default::default())
        .build()
        .expect("failed to build the 'plugin-zero-template' mock webview");

    // --- Coherence (plan §5A2): every registered command must reach main. ---
    let denied_for_main: Vec<&str> = STUB_COMMAND_NAMES
        .iter()
        .filter(|&&cmd| invoke(&main, cmd).is_err())
        .copied()
        .collect();
    assert!(
        denied_for_main.is_empty(),
        "main is missing a grant for: {denied_for_main:?} — the #363 flip is all-or-nothing, so \
         an ungranted command silently breaks main. Grant it via capabilities/default.json or one \
         of the permissions/sets/*.toml sets aggregated into \"main-ui\"."
    );

    // --- Denial (plan §5B): representative dangerous spread + benign control,
    // proven against the zero-permission template, exactly the spread the
    // #360 Phase-0.5 spike's Check 1 table validated. ---
    const DANGEROUS_SPREAD: &[&str] = &["orch_grant_merge", "git_push", "ft_write_file", "spawn_pty", "open_in_editor"];
    const BENIGN_CONTROL: &str = "pty_backend_info";

    for &cmd in DANGEROUS_SPREAD {
        let res = invoke(&plugin, cmd);
        assert!(
            res.is_err(),
            "zero-permission window ('plugin-zero-template') should be DENIED {cmd}, got {res:?} — \
             the #360 Slice C zero-grant template must not leak a dangerous command"
        );
    }

    // The benign control is denied for the zero-permission window too (zero
    // permissions means zero) but allowed for main — proving this is a real
    // per-label ACL check, not a broken IPC pipe that would deny everything
    // globally (which would make the dangerous-spread denials meaningless).
    assert!(
        invoke(&plugin, BENIGN_CONTROL).is_err(),
        "zero-permission window should deny the benign control {BENIGN_CONTROL} too"
    );
    assert!(
        invoke(&main, BENIGN_CONTROL).is_ok(),
        "main should still allow the benign control {BENIGN_CONTROL} — if this fails, the deny \
         above is not per-label, it's global, and proves nothing"
    );
}
