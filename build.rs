fn main() {
    println!("cargo:rerun-if-changed=assets/NetSpeedMonitor.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winres::WindowsResource::new()
            .set_icon("assets/NetSpeedMonitor.ico")
            .compile()
            .expect("failed to embed the NetSpeedMonitor application icon");
    }
}
