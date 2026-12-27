//! dj-organizer window. The work and every decision are in the library; this file only connects it to Tauri.

use std::sync::Arc;

use dj_organizer_desktop::{App, Progress, SoundCard, System};
use serde_json::Value;
use tauri::{Manager, State, WindowEvent, ipc::Channel};

#[tauri::command]
async fn api(
    app: State<'_, Arc<App>>,
    cmd: String,
    args: Value,
    on_progress: Channel<Progress>,
) -> Result<Value, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.dispatch(&cmd, args, &mut |p| {
            // A page that is gone needs no progress.
            let _ = on_progress.send(p);
        })
    })
    .await
    .map_err(|_| {
        "Something went wrong inside dj-organizer. Restart it; nothing is lost.".to_owned()
    })?
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            app.manage(Arc::new(App::new(
                App::default_config(),
                Box::new(System),
                Box::new(SoundCard),
            )));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![api])
        .on_window_event(|window, event| {
            // Half a format or half an export leaves an unusable stick.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.state::<Arc<App>>().keeps_window_open()
            {
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
        .expect("the window could not be opened");
}
