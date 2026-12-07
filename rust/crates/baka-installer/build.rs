fn main() {
    #[cfg(target_os = "windows")]
    {
        let icon_path = std::path::Path::new("../../../src-tauri/icons/icon.ico");
        let mut res = tauri_winres::WindowsResource::new();
        if icon_path.is_file() {
            res.set_icon(&icon_path.to_string_lossy());
        }
        res.set("ProductName", "BakaMusic Setup");
        res.set("FileDescription", "BakaMusic Modern Installer");
        res.set("LegalCopyright", "Copyright (c) BakaMusic");
        let _ = res.compile();
    }
}
