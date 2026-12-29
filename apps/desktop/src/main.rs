//! dj-organizer window. The work and every decision are in the library; this file only connects it to Tauri.

// No console window beside the window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod screen;

use std::sync::Arc;

use dj_organizer_desktop::{App, DRAWING, Progress, SoundCard, System, SystemPorts};
use dj_organizer_update::Restart;
use serde_json::Value;
use tauri::{Manager, State, WindowEvent, ipc::Channel};

#[tauri::command]
async fn api(
    window: tauri::WebviewWindow,
    app: State<'_, Arc<App>>,
    cmd: String,
    args: Value,
    on_progress: Channel<Progress>,
) -> Result<Value, String> {
    // The one request that is about the window.
    if cmd == "full_screen" {
        return Ok(screen::request(&window, args["change"].as_str()));
    }
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let answer = app.dispatch(&cmd, args, &mut |p| {
            // A page that is gone needs no progress.
            let _ = on_progress.send(p);
        });
        match app.take_restart() {
            Some(new) => restart(&window, &app, new),
            None => answer,
        }
    })
    .await
    .map_err(|_| {
        "Something went wrong inside dj-organizer. Restart it; nothing is lost.".to_owned()
    })?
}

/// Ends this program and starts the new version. When that fails the window comes back.
fn restart(window: &tauri::WebviewWindow, app: &App, new: Restart) -> Result<Value, String> {
    screen::closing(&window.as_ref().window());
    let _ = window.hide();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match new.start(&args, &DRAWING) {
        Ok(()) => window.app_handle().exit(0),
        Err(why) => {
            app.restart_failed();
            let _ = window.show();
            return Err(why.to_owned());
        }
    }
    Ok(Value::Null)
}

/// Starts the program again with the page drawn by the processor. WebKit takes these only from
/// the environment. On a graphics card whose memory is full, for example with a language model,
/// its page process crashes and the window freezes.
#[cfg(target_os = "linux")]
fn draw_without_graphics_card() {
    use std::os::unix::process::CommandExt;

    const DONE: &str = DRAWING[0];
    const MESA: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";
    if std::env::var_os(DONE).is_some() {
        return;
    }
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let mut again = std::process::Command::new(program);
    again
        .args(std::env::args_os().skip(1))
        .env(DONE, "processor")
        .env("WEBKIT_DISABLE_COMPOSITING_MODE", "1")
        .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
        .env("LIBGL_ALWAYS_SOFTWARE", "1");
    if std::path::Path::new(MESA).exists() {
        again.env("__EGL_VENDOR_LIBRARY_FILENAMES", MESA);
    }
    // Comes back only when it failed; then the window opens the usual way.
    let error = again.exec();
    eprintln!("The page is drawn by the graphics card: {error}");
}

/// Loads the page again when its process died. The library, the decks and a running job live in
/// this process and go on. A page that keeps dying is left alone.
#[cfg(target_os = "linux")]
fn revive_page(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use webkit2gtk::WebViewExt;

    window.with_webview(|page| {
        let left = std::cell::Cell::new(3);
        page.inner()
            .connect_web_process_terminated(move |view, why| {
                eprintln!("The page stopped ({why:?}).");
                if left.get() > 0 {
                    left.set(left.get() - 1);
                    view.reload();
                }
            });
    })
}

fn main() {
    #[cfg(target_os = "linux")]
    draw_without_graphics_card();
    tauri::Builder::default()
        .setup(|app| {
            let own = App::new(App::default_config(), Box::new(System), Box::new(SoundCard));
            let own = own
                .with_midi(Box::new(SystemPorts::default()))
                .with_updates(App::real_updates());
            let own = Arc::new(own);
            own.watch();
            app.manage(own);
            app.manage(screen::Shown::default());
            if let Some(window) = app.get_webview_window("main") {
                #[cfg(target_os = "linux")]
                revive_page(&window)?;
                screen::open(&window)?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![api])
        .on_window_event(|window, event| match event {
            // Half a format or half an export leaves an unusable stick.
            WindowEvent::CloseRequested { api, .. } => {
                let app = window.state::<Arc<App>>();
                if app.keeps_window_open() {
                    api.prevent_close();
                } else {
                    screen::closing(window);
                    app.finish();
                }
            }
            #[cfg(not(target_os = "linux"))]
            WindowEvent::Resized(_) => screen::resized(window),
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("the window could not be opened");
}
