//! Windows build resources: embed the app icon and version metadata into
//! `jpdf.exe` so Explorer, file associations (DefaultIcon) and the installer
//! show the real black-tile / red-J icon and product name. The icon bytes come
//! from `assets/jpdf.ico` (regenerate with `cargo run --release --example gen_icon`).
//! Other platforms need nothing here.

fn main() {
    println!("cargo:rerun-if-changed=assets/jpdf.ico");

    #[cfg(target_os = "windows")]
    {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
        let numeric: String = version
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let mut parts: Vec<&str> = numeric.split('.').collect();
        while parts.len() < 4 {
            parts.push("0");
        }
        let version4 = parts[..4].join(".");

        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/jpdf.ico");
        resource.set("ProductName", "jpdf");
        resource.set("FileDescription", "jpdf - a fast, lightweight PDF reader");
        resource.set("CompanyName", "jpdf");
        resource.set("LegalCopyright", "MIT OR Apache-2.0");
        resource.set("OriginalFilename", "jpdf.exe");
        resource.set("FileVersion", &version4);
        resource.set("ProductVersion", &version4);
        if let Err(error) = resource.compile() {
            // Don't break builds on machines without the Windows SDK resource
            // compiler; the app still runs, just without an embedded exe icon.
            println!("cargo:warning=could not embed the Windows icon/version resources: {error}");
        }
    }
}
