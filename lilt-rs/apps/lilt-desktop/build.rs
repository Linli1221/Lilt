fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        println!("cargo:rerun-if-changed=lilt.rc");
        println!("cargo:rerun-if-changed=lilt.manifest.xml");
        println!("cargo:rerun-if-changed=assets/lilt.ico");
        embed_resource::compile("lilt.rc", embed_resource::NONE)
            .manifest_required()
            .expect("failed to compile Windows resource and manifest");
    }
}
