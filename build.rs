fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    res.set("FileDescription", "Apex WASD");
    res.set("ProductName", "Apex WASD");
    res.compile().expect("embed icon");
}
