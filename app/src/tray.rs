use std::sync::{Arc, Mutex};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager};
use xfer_core::paths::lock;
use xfer_core::protocol::Command;

use crate::bridge::Bridge;

const TRAY_ID: &str = "main";

/// The tooltip last handed to the tray, so a burst of job events does not rewrite it with the same text.
#[derive(Default)]
pub struct Tooltip(Mutex<String>);

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn build(app: &App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause_all", "Pause all", true, None::<&str>)?;
    let resume = MenuItem::with_id(app, "resume_all", "Resume all", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &pause, &resume, &separator, &quit])?;
    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("xfer")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "pause_all" => send(app, Command::PauseAll),
            "resume_all" => send(app, Command::ResumeAll),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn send(app: &AppHandle, cmd: Command) {
    let bridge = Arc::clone(&app.state::<Arc<Bridge>>());
    tauri::async_runtime::spawn_blocking(move || bridge.request(&cmd));
}

/// Puts the overall progress in the tray tooltip.
pub fn refresh(app: &AppHandle) {
    let text = app.state::<Arc<Bridge>>().summary();
    let tooltip = app.state::<Tooltip>();
    let mut last = lock(&tooltip.0);
    if *last != text {
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            let _ = tray.set_tooltip(Some(&text));
        }
        *last = text;
    }
}
