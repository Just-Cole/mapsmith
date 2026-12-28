fn main() {
    println!("cargo:rerun-if-env-changed=MAPSMITH_VERSION");
    println!("cargo:rerun-if-env-changed=MAPSMITH_RELEASE");
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../installer/mapsmith.ico");
        let mut r = winresource::WindowsResource::new();
        r.set_icon("../../installer/mapsmith.ico").set("ProductName", "Mapsmith").set("FileDescription", "Mapsmith");
        r.compile().expect("could not add the icon");
    }
}
