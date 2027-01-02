fn main() {
    println!("cargo:rerun-if-changed=src/tray.rc");
    println!("cargo:rerun-if-changed=src/tray.manifest");
    println!("cargo:rerun-if-changed=../entry/src/aun.ico");
    // テストの実行ファイルでも、同じ部品で窓を作る。
    embed_resource::compile_for_everything("src/tray.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
