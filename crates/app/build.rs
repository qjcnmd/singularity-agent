fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../apps/desktop/dist");
        println!("cargo:rerun-if-changed=../../apps/desktop/resources/icon.ico");
        let windows =
            tauri_build::WindowsAttributes::new().window_icon_path("../../apps/desktop/resources/icon.ico");
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))?;
    }
    Ok(())
}
