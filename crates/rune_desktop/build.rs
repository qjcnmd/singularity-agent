#[cfg(windows)]
fn main() {
    println!("cargo:rerun-if-changed=../../apps/desktop/resources/icon.ico");
    let rc_path = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("icon.rc");
    // Numeric resource ID `1` matches `rune::set_app_icon_resource(1)` in `main.rs`.
    let ico_path = std::path::Path::new("../../apps/desktop/resources/icon.ico")
        .canonicalize()
        .expect("apps/desktop/resources/icon.ico");
    // Strip Windows verbatim prefix `\\?\` for rc.exe compatibility.
    let ico_str = ico_path.to_string_lossy();
    let ico_clean = ico_str.strip_prefix(r"\\?\").unwrap_or(&ico_str).replace('\\', "/");
    std::fs::write(&rc_path, format!("1 ICON \"{ico_clean}\"\n")).expect("write icon.rc");
    let _ = embed_resource::compile(&rc_path, embed_resource::NONE);
}

#[cfg(not(windows))]
fn main() {}
