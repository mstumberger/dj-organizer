//! Full screen. The window belongs to the program; the library knows nothing of it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use dj_organizer_desktop::App;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindow, Wry};

/// Whether the window is full screen, as the window itself last said.
#[derive(Default)]
pub struct Shown(AtomicBool);

fn shown(from: &impl Manager<Wry>) -> bool {
    from.state::<Shown>().0.load(Ordering::SeqCst)
}

/// Tells the page when the state is another one than before.
fn now(window: &WebviewWindow, on: bool) {
    if window.state::<Shown>().0.swap(on, Ordering::SeqCst) != on {
        // The page has no permission to listen to the window; it hears an event of its own.
        let _ = window.eval(format!(
            "window.dispatchEvent(new CustomEvent('full-screen', {{ detail: {on} }}))"
        ));
    }
}

/// Follows the window, also when the window manager changes it: a shortcut or the title bar.
#[cfg(target_os = "linux")]
pub fn watch(window: &WebviewWindow) -> tauri::Result<()> {
    use gtk::{gdk::WindowState, glib::Propagation, prelude::WidgetExt};

    let told = window.clone();
    window
        .gtk_window()?
        .connect_window_state_event(move |_, event| {
            let state = event.new_window_state();
            now(&told, state.contains(WindowState::FULLSCREEN));
            Propagation::Proceed
        });
    Ok(())
}

/// Elsewhere every change of the state comes with a new size.
#[cfg(not(target_os = "linux"))]
pub fn resized(window: &tauri::Window) {
    if let Some(window) = window.get_webview_window(window.label()) {
        now(&window, window.is_fullscreen().unwrap_or(false));
    }
}

fn set(window: &WebviewWindow, on: bool) {
    if let Err(error) = window.set_fullscreen(on) {
        eprintln!("Full screen could not be changed: {error}");
    }
}

/// The page asks for the state (no change), or for a change; a change is told when it happens.
pub fn request(window: &WebviewWindow, change: Option<&str>) -> Value {
    match change {
        Some("toggle") => set(window, !shown(window)),
        Some("leave") => set(window, false),
        _ => return json!({"on": shown(window)}),
    }
    Value::Null
}

/// Opens the window the way it was closed. Its normal size stays as it was.
pub fn open(window: &WebviewWindow) -> tauri::Result<()> {
    #[cfg(target_os = "linux")]
    watch(window)?;
    if window.state::<Arc<App>>().opens_full_screen() {
        set(window, true);
    }
    Ok(())
}

pub fn closing(window: &tauri::Window) {
    let app = window.state::<Arc<App>>();
    if let Err(error) = app.remember_full_screen(shown(window)) {
        eprintln!("The window state could not be saved: {error:#}");
    }
}
