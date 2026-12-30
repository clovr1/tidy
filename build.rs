// Puts the icon into the Windows exe (a no-op on other targets).
fn main() {
    println!("cargo:rerun-if-changed=assets/tidy.rc");
    println!("cargo:rerun-if-changed=assets/tidy.ico");
    let _ = embed_resource::compile("assets/tidy.rc", embed_resource::NONE);
}
