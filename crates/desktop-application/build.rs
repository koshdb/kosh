fn main() {
    use std::{env, fs, path::PathBuf};
    println!("cargo:rerun-if-env-changed=KOSH_DRIVER_DIR");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("drivers.json");
    let target = env::var("TARGET").unwrap();
    println!("cargo:rustc-env=KOSH_TARGET={target}");
    if let Some(dir) = env::var_os("KOSH_DRIVER_DIR") {
        let version = env!("CARGO_PKG_VERSION");
        let index = PathBuf::from(dir).join(format!("kosh-drivers-{version}-{target}.json"));
        println!("cargo:rerun-if-changed={}", index.display());
        fs::copy(&index, output).expect("Build the target's drivers before packaging Kosh");
    } else {
        fs::write(output, "{}").unwrap();
    }
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=../../packaging/windows/kosh.rc");
        println!("cargo:rerun-if-changed=../../packaging/assets/kosh.ico");
        let _ = embed_resource::compile("../../packaging/windows/kosh.rc", embed_resource::NONE);
    }
}
