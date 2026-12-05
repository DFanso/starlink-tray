//! System tray (Windows, Linux) / menu-bar item (macOS).

use anyhow::Result;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use crate::{
    app::{Health, Snapshot, Status},
    icon::{self, IconSpec},
    settings,
    usage::{fmt_gb, icon_label},
};

pub enum TrayAction {
    TogglePopup,
    Dashboard,
    Refresh,
    SpeedTest,
    OpenAccount,
    SignIn,
    ToggleIconUsage,
    ToggleStartAtLogin,
    ToggleNotifications,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    show: MenuItem,
    dashboard: MenuItem,
    refresh: MenuItem,
    speedtest: MenuItem,
    open: MenuItem,
    sign_in: MenuItem,
    icon_usage: CheckMenuItem,
    start_at_login: CheckMenuItem,
    notifications: CheckMenuItem,
    quit: MenuItem,
}

/// On macOS the icon is a template image (the OS tints it) and the usage text sits next to it.
/// A template keeps only the alpha channel, so while a status dot is showing the icon is drawn in
/// full colour instead, with the rings in the menu bar's own text colour.
const MAC: bool = cfg!(target_os = "macos");

/// Whether the macOS menu bar is dark (Dark Mode). `defaults` only runs while a dot is showing.
#[cfg(target_os = "macos")]
fn dark_menu_bar() -> bool {
    std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "Dark")
}

#[cfg(not(target_os = "macos"))]
fn dark_menu_bar() -> bool {
    false
}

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

/// Status dot colour: orange for "needs attention", red for "dish offline".
fn dot(health: Health, status: &Status) -> Option<[u8; 3]> {
    if matches!(status, Status::SignInRequired) {
        return Some(icon::WARN);
    }
    match health {
        Health::Offline => Some(icon::BAD),
        Health::Degraded => Some(icon::WARN),
        Health::Online | Health::Unknown => None,
    }
}

/// The icon, and whether macOS should draw it as a template.
fn make_icon(
    data: &Snapshot,
    status: &Status,
    health: Health,
    show_usage: bool,
) -> Option<(Icon, bool)> {
    let dot = dot(health, status);
    let template = MAC && dot.is_none();
    let mono = match (MAC, template) {
        (false, _) => None,
        (true, true) => Some([0, 0, 0]),
        (true, false) if dark_menu_bar() => Some([255, 255, 255]),
        (true, false) => Some([0, 0, 0]),
    };
    let (rgba, w, h) = match (&data.usage, show_usage && !MAC) {
        (Some(u), true) => {
            let label = icon_label(u.total_gb);
            let rgba = icon::render(&IconSpec {
                label: &label,
                progress: Some(u.cycle_fraction()),
                alert: dot.is_some(),
                dark_text: light_taskbar(),
            });
            (rgba, icon::SIZE, icon::SIZE)
        }
        _ => icon::logo(dot, mono)?,
    };
    Some((Icon::from_rgba(rgba, w, h).ok()?, template))
}

impl Tray {
    pub fn new(show_usage: bool, notify: bool) -> Result<Self> {
        let status = MenuItem::new("Loading…", false, None);
        let show = MenuItem::new("Show usage", true, None);
        let dashboard = MenuItem::new("Open dashboard", true, None);
        let refresh = MenuItem::new("Refresh now", true, None);
        let speedtest = MenuItem::new("Run speed test", true, None);
        let open = MenuItem::new("Open Starlink account", true, None);
        let sign_in = MenuItem::new("Sign in / switch account…", true, None);
        let icon_usage = CheckMenuItem::new("Show GB on tray icon", !MAC, show_usage && !MAC, None);
        let start_at_login =
            CheckMenuItem::new("Start at login", true, settings::start_at_login(), None);
        let notifications = CheckMenuItem::new("Notifications", true, notify, None);
        let quit = MenuItem::new("Quit", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &status,
            &PredefinedMenuItem::separator(),
            &show,
            &dashboard,
            &refresh,
            &speedtest,
            &open,
            &sign_in,
            &PredefinedMenuItem::separator(),
            &icon_usage,
            &start_at_login,
            &notifications,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Starlink usage")
            .with_menu_on_left_click(false);
        if let Some((icon, template)) =
            make_icon(&Snapshot::default(), &Status::Ok, Health::Unknown, false)
        {
            // The templated setters only exist on macOS.
            #[cfg(target_os = "macos")]
            {
                builder = if template {
                    builder.with_icon_templated(icon)
                } else {
                    builder.with_icon(icon)
                };
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = template;
                builder = builder.with_icon(icon);
            }
        }
        let icon = builder.build()?;

        Ok(Self {
            icon,
            status,
            show,
            dashboard,
            refresh,
            speedtest,
            open,
            sign_in,
            icon_usage,
            start_at_login,
            notifications,
            quit,
        })
    }

    pub fn update(
        &self,
        data: &Snapshot,
        status: &Status,
        health: Health,
        latency: Option<f64>,
        busy: bool,
        show_usage: bool,
        notify: bool,
    ) {
        if let Some((icon, template)) = make_icon(data, status, health, show_usage) {
            #[cfg(target_os = "macos")]
            let _ = if template {
                self.icon.set_icon_templated(Some(icon))
            } else {
                self.icon.set_icon(Some(icon))
            };
            #[cfg(not(target_os = "macos"))]
            let _ = (template, self.icon.set_icon(Some(icon)));
        }

        let status_line = match status {
            Status::Ok => None,
            Status::SignInRequired => Some("Sign-in required".to_string()),
            Status::Error(e) => Some(format!("Couldn't refresh: {e}")),
        };
        let health = match health {
            Health::Offline => Some("Dish offline".to_string()),
            Health::Online | Health::Degraded => latency.map(|ms| format!("Online · {ms:.0} ms")),
            Health::Unknown => None,
        };

        // Text next to the icon (macOS menu bar; the SNI title on Linux, which some panels show).
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let title = match (&data.usage, status) {
                (_, Status::SignInRequired) => "Sign in".to_string(),
                (Some(u), _) => fmt_gb(u.total_gb),
                (None, _) => String::new(),
            };
            self.icon.set_title(Some(title));
        }

        let tooltip = match &data.usage {
            Some(u) => {
                let left = u.days_left().ceil() as i64;
                let mut lines = vec![
                    format!("Starlink: {} this cycle", fmt_gb(u.total_gb)),
                    format!(
                        "Today {} · {left} day{} left",
                        fmt_gb(u.today_gb()),
                        if left == 1 { "" } else { "s" }
                    ),
                ];
                lines.extend(health.clone());
                lines.extend(status_line.clone());
                lines.join("\n")
            }
            None => format!(
                "Starlink usage\n{}",
                status_line.clone().unwrap_or_else(|| if busy {
                    "Loading…".into()
                } else {
                    "No data yet".into()
                })
            ),
        };
        // Windows limits tooltips to 127 characters.
        let tooltip: String = tooltip.chars().take(120).collect();
        let _ = self.icon.set_tooltip(Some(tooltip));

        self.status.set_text(match (&data.usage, status_line) {
            (_, Some(s)) => s,
            (Some(u), None) => format!(
                "{} used · {}",
                fmt_gb(u.total_gb),
                health.unwrap_or_else(|| "updated".into())
            ),
            (None, None) => "Loading…".into(),
        });
        self.icon_usage.set_checked(show_usage && !MAC);
        self.start_at_login.set_checked(settings::start_at_login());
        self.notifications.set_checked(notify);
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
            } else if id == self.dashboard.id() {
                TrayAction::Dashboard
            } else if id == self.refresh.id() {
                TrayAction::Refresh
            } else if id == self.speedtest.id() {
                TrayAction::SpeedTest
            } else if id == self.open.id() {
                TrayAction::OpenAccount
            } else if id == self.sign_in.id() {
                TrayAction::SignIn
            } else if id == self.icon_usage.id() {
                TrayAction::ToggleIconUsage
            } else if id == self.start_at_login.id() {
                TrayAction::ToggleStartAtLogin
            } else if id == self.notifications.id() {
                TrayAction::ToggleNotifications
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
