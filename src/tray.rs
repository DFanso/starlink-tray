//! System tray (Windows, Linux) / menu-bar item (macOS).

use anyhow::Result;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use crate::{
    app::Status,
    icon::{self, IconSpec},
    settings,
    usage::{Usage, fmt_gb, icon_label},
};

pub enum TrayAction {
    TogglePopup,
    Refresh,
    OpenAccount,
    SignIn,
    ToggleStartAtLogin,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    show: MenuItem,
    refresh: MenuItem,
    open: MenuItem,
    sign_in: MenuItem,
    start_at_login: CheckMenuItem,
    quit: MenuItem,
}

/// On macOS the icon is a template image (the OS tints it) and the usage text sits next to it.
const MAC: bool = cfg!(target_os = "macos");

fn light_taskbar() -> bool {
    #[cfg(windows)]
    {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
            .map(|v| v == 1)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        MAC // template images just need opaque pixels
    }
}

fn make_icon(label: &str, progress: Option<f64>, alert: bool) -> Option<Icon> {
    let rgba = icon::render(&IconSpec { label, progress, alert, dark_text: light_taskbar() });
    Icon::from_rgba(rgba, icon::SIZE, icon::SIZE).ok()
}

impl Tray {
    pub fn new() -> Result<Self> {
        let status = MenuItem::new("Loading…", false, None);
        let show = MenuItem::new("Show usage", true, None);
        let refresh = MenuItem::new("Refresh now", true, None);
        let open = MenuItem::new("Open Starlink account", true, None);
        let sign_in = MenuItem::new("Sign in / switch account…", true, None);
        let start_at_login = CheckMenuItem::new("Start at login", true, settings::start_at_login(), None);
        let quit = MenuItem::new("Quit", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &status,
            &PredefinedMenuItem::separator(),
            &show,
            &refresh,
            &open,
            &sign_in,
            &PredefinedMenuItem::separator(),
            &start_at_login,
            &quit,
        ])?;

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Starlink usage")
            .with_menu_on_left_click(false);
        if let Some(icon) = make_icon("SL", None, false) {
            #[cfg(target_os = "macos")]
            {
                builder = builder.with_icon_templated(icon);
            }
            #[cfg(not(target_os = "macos"))]
            {
                builder = builder.with_icon(icon);
            }
        }
        let icon = builder.build()?;

        Ok(Self { icon, status, show, refresh, open, sign_in, start_at_login, quit })
    }

    pub fn update(&self, usage: Option<&Usage>, status: &Status, busy: bool) {
        let alert = matches!(status, Status::SignInRequired);
        let status_line = match status {
            Status::Ok => None,
            Status::SignInRequired => Some("Sign-in required".to_string()),
            Status::Error(e) => Some(format!("Couldn't refresh: {e}")),
        };

        let (label, progress) = match usage {
            Some(u) if !MAC => (icon_label(u.total_gb), Some(u.cycle_fraction())),
            _ => ("SL".to_string(), None),
        };
        let icon = make_icon(&label, progress, alert);
        #[cfg(target_os = "macos")]
        let _ = self.icon.set_icon_templated(icon);
        #[cfg(not(target_os = "macos"))]
        let _ = self.icon.set_icon(icon);

        // Text next to the icon (macOS menu bar, Linux AppIndicator label).
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let title = match usage {
                Some(u) => format!("{}{}", fmt_gb(u.total_gb), if alert { " ⚠" } else { "" }),
                None if alert => "Sign in".to_string(),
                None => String::new(),
            };
            self.icon.set_title(Some(title));
        }

        let tooltip = match usage {
            Some(u) => {
                let left = u.days_left().ceil() as i64;
                format!(
                    "Starlink: {} this cycle\nToday {} · {left} day{} left\n{}",
                    fmt_gb(u.total_gb),
                    fmt_gb(u.today_gb()),
                    if left == 1 { "" } else { "s" },
                    status_line.clone().unwrap_or_else(|| format!("Updated {}", u.fetched_at.format("%H:%M")))
                )
            }
            None => format!(
                "Starlink usage\n{}",
                status_line.clone().unwrap_or_else(|| if busy { "Loading…".into() } else { "No data yet".into() })
            ),
        };
        let tooltip: String = tooltip.chars().take(120).collect();
        let _ = self.icon.set_tooltip(Some(tooltip));

        self.status.set_text(match usage {
            Some(u) => format!("{} used · updated {}", fmt_gb(u.total_gb), u.fetched_at.format("%H:%M")),
            None => status_line.unwrap_or_else(|| "Loading…".into()),
        });
        self.start_at_login.set_checked(settings::start_at_login());
    }

    pub fn set_start_at_login_checked(&self, checked: bool) {
        self.start_at_login.set_checked(checked);
    }

    /// Drains pending tray / menu events.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                actions.push(TrayAction::TogglePopup);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let id = event.id();
            let action = if id == self.show.id() {
                TrayAction::TogglePopup
            } else if id == self.refresh.id() {
                TrayAction::Refresh
            } else if id == self.open.id() {
                TrayAction::OpenAccount
            } else if id == self.sign_in.id() {
                TrayAction::SignIn
            } else if id == self.start_at_login.id() {
                TrayAction::ToggleStartAtLogin
            } else if id == self.quit.id() {
                TrayAction::Quit
            } else {
                continue;
            };
            actions.push(action);
        }
        actions
    }
}
