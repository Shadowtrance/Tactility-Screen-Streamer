fn main() {
    #[cfg(target_os = "windows")]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        resource.set("ProductName", "Tactility Screen Streamer");
        resource.set("FileDescription", "Tactility Screen Streamer");
        resource.set("LegalCopyright", "Tactility");
        resource
            .compile()
            .expect("failed to compile Windows resources");
    }
}
