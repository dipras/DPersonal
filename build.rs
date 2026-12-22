fn main() {
    // Embed the exe icon.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/icon.ico");
        res.set("ProductName", "DPersonal");
        res.set("FileDescription", "DPersonal");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon embed failed: {e}");
        }
    }

    // Release builds bundle libmpv so the setup is one file (dev builds skip it: 120 MB).
    println!("cargo::rustc-check-cfg=cfg(embed_mpv)");
    println!("cargo:rerun-if-changed=lib/libmpv-2.dll");
    if std::env::var("PROFILE").as_deref() == Ok("release") && std::path::Path::new("lib/libmpv-2.dll").is_file() {
        println!("cargo:rustc-cfg=embed_mpv");
    }
}