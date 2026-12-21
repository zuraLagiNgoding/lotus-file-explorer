fn main() {
    // The Slint compiler recurses deeply on long handler chains (e.g. the
    // keyboard handler in ui/app.slint); the default 1 MB main-thread stack on
    // Windows is not enough, so compile on a thread with a larger stack.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| slint_build::compile("ui/app.slint").unwrap())
        .unwrap()
        .join()
        .unwrap();

    // Executable icon + version resource, so Explorer, the taskbar and Task
    // Manager show "Lotus" with its icon. assets/lotus.ico is rendered from
    // ui/lotus.svg (see DEVELOPMENT.md).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/lotus.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/lotus.ico")
            .set("ProductName", "Lotus")
            .set("FileDescription", "Lotus file manager")
            .set("InternalName", "lotus")
            .set("OriginalFilename", "lotus.exe");
        if let Err(err) = res.compile() {
            // Missing Windows SDK resource compiler: build without the icon.
            println!("cargo:warning=could not embed the Lotus icon: {err}");
        }
    }
}
