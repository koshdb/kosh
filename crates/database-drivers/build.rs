fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // A package only needs the frameworks referenced by that particular driver.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bin=kosh-driver=-Wl,-dead_strip_dylibs");
    }
}
