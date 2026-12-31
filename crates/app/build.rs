use std::env;
use std::path::PathBuf;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let packaging = manifest_dir.join("../../packaging");
    let resource = packaging.join("AppIcon.rc");
    println!("cargo:rerun-if-changed={}", resource.display());
    println!(
        "cargo:rerun-if-changed={}",
        packaging.join("AppIcon.ico").display()
    );

    embed_resource::compile(resource, embed_resource::ParamsIncludeDirs(vec![packaging]))
        .manifest_required()
        .expect("failed to embed the Windows application icon");
}
