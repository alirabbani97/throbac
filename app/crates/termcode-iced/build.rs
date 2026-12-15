//! Windows: puts throbac.rc's icon into the exe. Nothing on other platforms, and nothing when a
//! Windows exe is cross-checked from Linux (no resource compiler there).
fn main() {
    println!("cargo:rerun-if-changed=throbac.rc");
    println!("cargo:rerun-if-changed=../../../launcher/throbac.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("throbac.rc", embed_resource::NONE).manifest_optional().expect("throbac.rc");
    }
}
