fn main() {
    #[cfg(target_os = "windows")]
    {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "gnu" {
            if let Ok(out_dir) = std::env::var("OUT_DIR") {
                let src = std::path::Path::new(r"C:\Windows\System32\shlwapi.dll");
                let dst = std::path::Path::new(&out_dir).join("shlwapi.dll");
                if src.exists() && !dst.exists() {
                    let _ = std::fs::copy(src, &dst);
                }
                println!("cargo:rustc-link-search=native={out_dir}");
            }
        }
    }
}
