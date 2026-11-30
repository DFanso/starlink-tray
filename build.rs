fn main() {
    // Window / taskbar / Explorer icon. GPUI loads icon resource 1 for its windows.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/starlink.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/starlink.ico", "1");
        res.set("FileDescription", "Starlink tray");
        res.set("ProductName", "starlink-tray");
        if let Err(e) = res.compile() {
            println!("cargo:warning=couldn't embed the Windows icon: {e}");
        }
    }
}
