//! Single-instance guard: the first instance listens on a fixed loopback port; later launches
//! connect to it (asking it to show its popup) and exit.

use std::{
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const PORT: u16 = 47_613;
const HELLO: &[u8] = b"starlink-tray:show";

static SHOW: AtomicBool = AtomicBool::new(false);

/// Returns a guard if this is the only instance. Otherwise pings the running one and returns
/// `None`.
pub fn acquire() -> Option<TcpListener> {
    match TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(listener) => {
            let accept = listener.try_clone().ok()?;
            std::thread::spawn(move || {
                for stream in accept.incoming().flatten() {
                    let mut stream = stream;
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 32];
                    if let Ok(n) = stream.read(&mut buf)
                        && &buf[..n] == HELLO
                    {
                        SHOW.store(true, Ordering::SeqCst);
                    }
                }
            });
            Some(listener)
        }
        Err(_) => {
            if let Ok(mut s) = TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, PORT).into(), Duration::from_secs(2)) {
                let _ = s.write_all(HELLO);
                None
            } else {
                // Port taken by something else entirely; don't block start-up because of it.
                log::warn!("instance port {PORT} is busy; skipping single-instance check");
                TcpListener::bind(("127.0.0.1", 0)).ok()
            }
        }
    }
}

/// True once after another launch asked us to show the popup.
pub fn show_requested() -> bool {
    SHOW.swap(false, Ordering::SeqCst)
}
