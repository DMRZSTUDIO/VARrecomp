fn main() {
    // Use the full Cargo version for display. Only the Windows numeric
    // resource and manifest have a fourth component.
    let version = env!("CARGO_PKG_VERSION");
    println!("cargo:rustc-env=VARRECOMP_DISPLAY_VERSION={version}");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/varrecomp.ico");
    println!("cargo:rerun-if-changed=assets/varrecomp.png");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set("ProductName", "VARrecomp");
        resource.set("CompanyName", "DMRZ STUDIO");
        resource.set(
            "FileDescription",
            "VARrecomp — VAR repacking and backup restore",
        );
        resource.set("OriginalFilename", &format!("VARrecomp {version}.exe"));
        resource.set("FileVersion", version);
        resource.set("ProductVersion", version);
        // Group icon 1 is the EXE's application icon (shortcut index 0).
        resource.set_icon("assets/varrecomp.ico");
        // Use a file resource: an inline RC string inserts spaces before the
        // XML declaration and can invalidate the activation-context manifest.
        let manifest = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
            .join("varrecomp.manifest");
        std::fs::write(
            &manifest,
            include_str!("app.manifest").replace("@VERSION@", version),
        )
        .expect("Write versioned application manifest");
        resource.set_manifest_file(manifest.to_str().expect("UTF-8 build path"));
        resource
            .compile()
            .expect("Compile Windows version, manifest, and icon resources");
    }
}
