// Embed assets/icon.ico into the exe so Explorer, Start search, and
// shortcuts show the keycap icon instead of the generic Windows app icon.
// The tray icon is still generated at runtime in src/main.rs.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        resource.set("ProductName", "pressedkeyboard");
        resource.set(
            "FileDescription",
            "Windows overlay that shows pressed keys and shortcuts as keycaps.",
        );
        if let Err(error) = resource.compile() {
            eprintln!("warning: failed to embed icon: {error}");
        }
    }
}
