fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../assets/icon.ico");
        winresource::WindowsResource::new()
            .set_icon("../assets/icon.ico")
            .set("ProductName", "DockPilot")
            .set("FileDescription", "DockPilot")
            .set("OriginalFilename", "DockPilot.exe")
            .compile()
            .expect("Resources");
    }
}
