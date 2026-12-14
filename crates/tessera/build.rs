fn main() {
    // Resources (manifest, icon, version info) exist only for Windows programs.
    // `TESSERA_NO_RESOURCES` skips them, so that the Windows target can be
    // type-checked on another system (`cargo check --target ...-windows-msvc`),
    // which has no resource compiler.
    println!("cargo:rerun-if-env-changed=TESSERA_NO_RESOURCES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var_os("TESSERA_NO_RESOURCES").is_some()
    {
        return;
    }
    for file in [
        "tessera.rc",
        "tesserac.rc",
        "common.rc2",
        "tessera.exe.manifest",
        "tessera.ico",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }

    let version = |key: &str| std::env::var(key).unwrap();
    let macros = [
        format!("VER_MAJOR={}", version("CARGO_PKG_VERSION_MAJOR")),
        format!("VER_MINOR={}", version("CARGO_PKG_VERSION_MINOR")),
        format!("VER_PATCH={}", version("CARGO_PKG_VERSION_PATCH")),
        format!("VER_STRING=\"{}\"", version("CARGO_PKG_VERSION")),
    ];

    // Embed manifest (per-monitor DPI v2, Common Controls 6), icon and version
    // info in both programs.
    for bin in ["tessera", "tesserac"] {
        embed_resource::compile_for(format!("{bin}.rc"), [bin], &macros)
            .manifest_required()
            .unwrap();
    }
}
