fn main() {
    println!("cargo:rerun-if-changed=assets/icone.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icone.ico")
            .set("ProductName", "Wiki")
            .set("FileDescription", "Wiki")
            .compile()
            .expect("impossible d'intégrer l'icône à l'exécutable");
    }
}
