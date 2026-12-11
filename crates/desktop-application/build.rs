fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=../../packaging/windows/kosh.rc");
        println!("cargo:rerun-if-changed=../../packaging/assets/kosh.ico");
        let _ = embed_resource::compile("../../packaging/windows/kosh.rc", embed_resource::NONE);
    }
}
