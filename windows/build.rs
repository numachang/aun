fn main() {
    println!("cargo:rerun-if-changed=src/icons");
    println!("cargo:rerun-if-changed=entry/src/aun.ico");
    // テストの実行ファイルからも、アイコンを読む。
    embed_resource::compile_for_everything("src/icons/icons.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
