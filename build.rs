fn main() {
    println!("cargo:rerun-if-changed=empaquetar/icono.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("empaquetar/icono.ico")
            .set("ProductName", "iRob Screen")
            .set("FileDescription", "iRob Screen")
            .set("OriginalFilename", "iRob Screen.exe")
            .set_language(0x0c0a)
            .compile()
            .expect("no se pudo incluir el icono");
    }
}
