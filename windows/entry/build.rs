fn main() {
    println!("cargo:rerun-if-changed=src/aun.ico");
    embed_resource::compile("src/aun.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
