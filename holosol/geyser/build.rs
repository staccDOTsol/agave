fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // Host threads can run Rust TLS destructors after the plugin object is dropped.
        println!("cargo::rustc-link-arg-cdylib=-Wl,-z,nodelete");
    }
}
