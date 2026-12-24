fn setup_system_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let Some(icon) = app.default_window_icon().cloned() else {
        eprintln!("LiteCowork system tray skipped: default window icon is unavailable");
        return Ok(());
    };

    let show_item = MenuItem::with_id(
        app,
        TRAY_MENU_SHOW_ID,
        "Show / Focus LiteCowork",
        true,
        None::<&str>,
    )?;
    let new_chat_item =
        MenuItem::with_id(app, TRAY_MENU_NEW_CHAT_ID, "New Chat", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(
        app,
        TRAY_MENU_QUIT_ID,
        "Quit LiteCowork",
        true,
        None::<&str>,
    )?;

    let menu = Menu::with_items(app, &[&show_item, &new_chat_item, &quit_item])?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(TRAY_TOOLTIP)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match resolve_tray_menu_action(event.id().as_ref()) {
            Some(TrayMenuAction::ShowMain) => {
                restore_and_focus_main_window(app);
            }
            Some(TrayMenuAction::NewChat) => {
                restore_and_focus_main_window(app);
                if let Err(error) = app.emit(TRAY_NEW_CHAT_EVENT, ()) {
                    eprintln!("LiteCowork tray failed to emit {TRAY_NEW_CHAT_EVENT}: {error}");
                }
            }
            Some(TrayMenuAction::Quit) => {
                shell_window_bridge::begin_watchdog_guarded_quit(app);
            }
            None => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_or_restore_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

/// Installs a dual-write synchronous panic hook for the Tauri desktop shell
/// (Phase A4) so `0xc0000409` / abort crashes flush diagnostics to stderr and
/// `%TEMP%/litecowork-shell-panic.log` before process termination.
fn install_shell_panic_hook() {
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
            "[litecowork-shell panic] pid={} location={} message={}\n{}\n",
            std::process::id(),
            location,
            payload,
            backtrace
        );
        let _ = std::io::stderr().write_all(report.as_bytes());
        let _ = std::io::stderr().flush();
        let path = std::env::temp_dir().join("litecowork-shell-panic.log");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = file.write_all(report.as_bytes());
            let _ = file.sync_all();
        }
        default_hook(info);
    }));
}

