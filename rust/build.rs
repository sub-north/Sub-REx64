fn main() {
    let icon = std::path::Path::new("../Nanolize.ico");
    if icon.is_file() {
        println!("cargo:rerun-if-changed=../Nanolize.ico");
        winresource::WindowsResource::new()
            .set_icon("../Nanolize.ico")
            .compile()
            .expect("Windows app icon");
    }
}
