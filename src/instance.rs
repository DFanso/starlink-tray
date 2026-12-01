//! Single-instance guard: the first instance listens on a fixed loopback port; later launches
//! connect to it (asking it to show its popup, the dashboard with `--dashboard`, or the sign-in
//! window with `--sign-in`) and exit.

use std::{
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};

const PORT: u16 = 47_613;
const SHOW: &[u8] = b"starlink-tray:show";
const DASHBOARD: &[u8] = b"starlink-tray:dashboard";
const SIGN_IN: &[u8] = b"starlink-tray:sign-in";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Popup = 1,
    Dashboard = 2,
    SignIn = 3,
}

static PENDING: AtomicU8 = AtomicU8::new(0);

/// What this launch asks for (from the command line).
pub fn requested() -> Request {
    if std::env::args().any(|a| a == "--dashboard") {
        Request::Dashboard
    } else if std::env::args().any(|a| a == "--sign-in") {
        Request::SignIn
    } else {
        Request::Popup
    }
}

/// Returns a guard if this is the only instance. Otherwise passes `request` to the running one
/// and returns `None`.
pub fn acquire(request: Request) -> Option<TcpListener> {
    match TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)) {
        Ok(listener) => {
            let accept = listener.try_clone().ok()?;
            std::thread::spawn(move || {
                for mut stream in accept.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 64];
                    let Ok(n) = stream.read(&mut buf) else {
                        continue;
                    };
                    let request = match &buf[..n] {
                        m if m == SHOW => Request::Popup,
                        m if m == DASHBOARD => Request::Dashboard,
                        m if m == SIGN_IN => Request::SignIn,
                        _ => continue,
                    };
                    PENDING.store(request as u8, Ordering::SeqCst);
                }
            });
            Some(listener)
        }
        Err(_) => {
            if let Ok(mut s) = TcpStream::connect_timeout(
                &(Ipv4Addr::LOCALHOST, PORT).into(),
                Duration::from_secs(2),
            ) {
                let _ = s.write_all(match request {
                    Request::Popup => SHOW,
                    Request::Dashboard => DASHBOARD,
                    Request::SignIn => SIGN_IN,
                });
                None
            } else {
                // Port taken by something else entirely; don't block start-up because of it.
                log::warn!("instance port {PORT} is busy; skipping single-instance check");
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()
            }
        }
    }
}

/// A request from another launch, once.
pub fn take_request() -> Option<Request> {
    match PENDING.swap(0, Ordering::SeqCst) {
        1 => Some(Request::Popup),
        2 => Some(Request::Dashboard),
        3 => Some(Request::SignIn),
        _ => None,
    }
}
