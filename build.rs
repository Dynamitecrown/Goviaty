fn main() {
    println!("cargo:rerun-if-changed=assets/goviaty.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/goviaty.ico")
        .compile()
        .expect("could not add the icon");
}
