fn main() {
    // VERSION is the one place the version of the app is written.
    println!("cargo:rerun-if-changed=VERSION");
    let version = std::fs::read_to_string("VERSION").expect("VERSION");
    let version = version.trim();
    println!("cargo:rustc-env=MOZVOX_VERSION={version}");

    // The icon and the details Windows shows for the program.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/mozvox.ico")
            .set("ProductName", "mozvox")
            .set("FileDescription", "mozvox music player")
            .set("FileVersion", version)
            .set("ProductVersion", version);
        res.compile().expect("the Windows resources");
    }

    let cfg = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", cfg).unwrap();
}
