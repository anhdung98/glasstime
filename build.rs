fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "Glasstime live clock wallpaper");
        if let Err(err) = res.compile() {
            println!("cargo:warning=no icon embedded: {err}");
        }
    }
}
