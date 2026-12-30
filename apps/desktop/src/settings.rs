//! desktop.json: what the program keeps between starts. Writing one thing keeps the others.

use std::{fs, path::Path, sync::Mutex};

use serde_json::{Map, Value};

use crate::{App, locked};

const FULL_SCREEN: &str = "full_screen";

/// The window and a request of the page may write at the same time.
static WRITING: Mutex<()> = Mutex::new(());

/// A file that is missing or is not an object reads as empty.
fn read(config: &Path) -> Map<String, Value> {
    fs::read(config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(crate) fn load(config: &Path, key: &str) -> Option<Value> {
    read(config).remove(key)
}

pub(crate) fn save(config: &Path, key: &str, value: Value) -> anyhow::Result<()> {
    let _one = locked(&WRITING);
    let mut all = read(config);
    all.insert(key.to_owned(), value);
    if let Some(dir) = config.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(config, serde_json::to_vec(&all)?)?;
    Ok(())
}

impl App {
    /// Whether the window was full screen when it was closed.
    pub fn opens_full_screen(&self) -> bool {
        read(&self.config).get(FULL_SCREEN) == Some(&Value::Bool(true))
    }

    /// Writes only a change, so a window that was never full screen leaves the file alone.
    pub fn remember_full_screen(&self, on: bool) -> anyhow::Result<()> {
        if on == self.opens_full_screen() {
            return Ok(());
        }
        save(&self.config, FULL_SCREEN, Value::Bool(on))
    }
}

#[cfg(test)]
mod tests {
    use dj_organizer_core::paths::{folder, plain};
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::{System, deck_tests::Mute};

    fn start(content: Option<&str>) -> (TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("new/desktop.json");
        if let Some(content) = content {
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(&config, content).unwrap();
        }
        let app = App::new(config, Box::new(System), Box::new(Mute::default()));
        (dir, app)
    }

    fn file(app: &App) -> Value {
        serde_json::from_slice(&fs::read(&app.config).unwrap()).unwrap()
    }

    #[test]
    fn a_missing_or_odd_file_means_a_normal_window() {
        for content in [
            None,
            Some(""),
            Some("not json {"),
            Some("[true]"),
            Some("null"),
            Some(r#"{"home": "/tmp/x"}"#),
            Some(r#"{"full_screen": "yes"}"#),
            Some(r#"{"full_screen": 1}"#),
            Some(r#"{"full_screen": null}"#),
        ] {
            let (_dir, app) = start(content);
            assert!(!app.opens_full_screen(), "{content:?}");
        }
    }

    #[test]
    fn the_state_is_remembered_and_forgotten() {
        let (_dir, app) = start(None);
        app.remember_full_screen(true).unwrap();
        assert!(app.opens_full_screen());
        app.remember_full_screen(false).unwrap();
        assert!(!app.opens_full_screen());
    }

    #[test]
    fn a_normal_window_writes_no_file() {
        let (_dir, app) = start(None);
        app.remember_full_screen(false).unwrap();
        assert!(!app.config.exists());
    }

    #[test]
    fn an_odd_file_is_replaced_when_there_is_something_to_keep() {
        let (_dir, app) = start(Some("not json {"));
        app.remember_full_screen(true).unwrap();
        assert_eq!(file(&app), json!({"full_screen": true}));
    }

    #[test]
    fn other_settings_stay() {
        let (_dir, app) = start(Some(r#"{"home": "/tmp/x", "later": [1, 2]}"#));
        app.remember_full_screen(true).unwrap();
        assert_eq!(
            file(&app),
            json!({"home": "/tmp/x", "later": [1, 2], "full_screen": true})
        );
    }

    #[test]
    fn choosing_the_master_folder_keeps_the_window_state() {
        let (dir, app) = start(Some(r#"{"full_screen": true, "later": 3}"#));
        let home = dir.path().join("DJ");
        app.dispatch(
            "set_home",
            json!({"path": home, "create": true}),
            &mut |_| {},
        )
        .unwrap();
        // Windows may give the temporary folder with a short name (RUNNER~1); the whole one is kept.
        let home = plain(folder(home).to_str().unwrap());
        assert_eq!(
            file(&app),
            json!({"home": home, "full_screen": true, "later": 3})
        );
    }
}
