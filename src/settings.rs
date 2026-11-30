//! Settings, cache, data directory, logging and start-at-login.

use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "starlink-tray";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// How often to poll Starlink, in minutes.
    pub refresh_minutes: u64,
    /// Optional service line override (e.g. `SL-DF-...`). Auto-detected when empty.
    pub service_line: Option<String>,
    /// Draw the GB used on the tray icon instead of the Starlink logo.
    pub icon_shows_usage: bool,
    /// Desktop notifications for outages, dish alerts and the data cap.
    pub notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            refresh_minutes: 15,
            service_line: None,
            icon_shows_usage: false,
            notifications: true,
        }
    }
}

/// Per-user data directory (`%LOCALAPPDATA%`, `~/Library/Application Support`, `~/.local/share`).
pub fn data_dir() -> PathBuf {
    let dir = dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Persistent browser profile shared by the hidden session webview and the sign-in window.
pub fn webview_dir() -> PathBuf {
    data_dir().join("webview")
}

impl Settings {
    fn path() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        match fs::read_to_string(Self::path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log::warn!("settings.json is invalid ({e}); using defaults");
                Self::default()
            }),
            Err(_) => {
                let s = Self::default();
                s.save();
                s
            }
        }
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::write(Self::path(), text);
        }
    }
}

pub fn load_cache<T: serde::de::DeserializeOwned>() -> Option<T> {
    let text = fs::read_to_string(data_dir().join("last-snapshot.json")).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_cache<T: Serialize>(value: &T) {
    if let Ok(text) = serde_json::to_string(value) {
        let _ = fs::write(data_dir().join("last-snapshot.json"), text);
    }
}

// ---------------------------------------------------------------- start at login

fn auto_launch() -> anyhow::Result<auto_launch::AutoLaunch> {
    let exe = std::env::current_exe()?;
    let mut builder = auto_launch::AutoLaunchBuilder::new();
    builder.set_app_name(APP_NAME);
    #[cfg(windows)]
    {
        // The Run key holds a command line: quote the path (it may contain spaces), and always
        // register for this user, also when the app happens to run elevated.
        builder
            .set_app_path(&format!("\"{}\"", exe.to_string_lossy()))
            .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser);
    }
    #[cfg(not(windows))]
    builder.set_app_path(&exe.to_string_lossy());
    Ok(builder.build()?)
}

pub fn start_at_login() -> bool {
    auto_launch()
        .and_then(|a| Ok(a.is_enabled()?))
        .unwrap_or(false)
}

pub fn set_start_at_login(enabled: bool) -> anyhow::Result<()> {
    let a = auto_launch()?;
    if enabled {
        a.enable()?
    } else {
        a.disable()?
    }
    Ok(())
}

// ---------------------------------------------------------------- logging

struct FileLogger {
    file: Mutex<fs::File>,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
            || metadata.target().starts_with(env!("CARGO_CRATE_NAME"))
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        // wry builds WebView2 synchronously with a nested message loop, during which GPUI
        // reports (harmless) re-entrancy errors for every frame. Keep them out of the log.
        if message.contains("RefCell already borrowed") {
            return;
        }
        let line = format!(
            "{} {:5} {}: {}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            record.level(),
            record.target(),
            message
        );
        if cfg!(debug_assertions) {
            eprint!("{line}");
        }
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

pub fn init_logging() {
    static LOGGER: OnceLock<FileLogger> = OnceLock::new();
    let path = data_dir().join("log.txt");
    if fs::metadata(&path)
        .map(|m| m.len() > 1024 * 1024)
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&path);
    }
    let Ok(file) = fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let logger = LOGGER.get_or_init(|| FileLogger {
        file: Mutex::new(file),
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}
