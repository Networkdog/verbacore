fn main() {
    println!("cargo:rerun-if-changed=res/icons/verbacore.ico");
    println!("cargo:rerun-if-changed=res/app.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let is_gnu = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("res/icons/verbacore.ico");
        // MinGW-w64 already links its own default-manifest.o; only attach custom manifest on MSVC
        // (runtime also calls SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2) at startup).
        if !is_gnu {
            res.set_manifest_file("res/app.manifest");
        }
        res.set("ProductName", "VerbaCore");
        res.set(
            "FileDescription",
            "AI-powered dictionary, translator and code explainer",
        );
        res.set("CompanyName", "Networkdog");
        res.set("LegalCopyright", "Copyright (c) VerbaCore 2025-2026");

        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            let has_path_windres = which_in_path("windres.exe").is_some()
                || which_in_path("x86_64-w64-mingw32-windres.exe").is_some();
            if !has_path_windres {
                if let Some(windres) = find_rustup_windres() {
                    res.set_windres_path(windres.to_string_lossy().as_ref());
                } else {
                    // Runtime loads embedded icon bytes via CreateIconFromResourceEx + SetProcessDpiAwarenessContext
                    return;
                }
            }
        }

        if let Err(err) = res.compile() {
            println!("cargo:warning=Failed to compile Windows resources: {err}");
        }
    }
}

fn which_in_path(exe: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_rustup_windres() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let toolchains = std::path::PathBuf::from(home)
        .join(".rustup")
        .join("toolchains");
    let entries = std::fs::read_dir(toolchains).ok()?;
    for entry in entries.flatten() {
        let bin_dir = entry
            .path()
            .join("lib")
            .join("rustlib")
            .join("x86_64-pc-windows-gnu")
            .join("bin");
        for name in ["windres.exe", "x86_64-w64-mingw32-windres.exe"] {
            let p = bin_dir.join(name);
            if p.is_file() {
                return Some(p);
            }
            let gcc_p = bin_dir.join("self-contained").join(name);
            if gcc_p.is_file() {
                return Some(gcc_p);
            }
        }
    }
    None
}
