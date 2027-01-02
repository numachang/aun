fn main() {
    println!("cargo:rerun-if-changed=../../windows/icons");
    println!("cargo:rerun-if-changed=../../windows/entry/src/aun.ico");
    // テストの実行ファイルからも、アイコンを読む。
    embed_resource::compile_for_everything("../../windows/icons/icons.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
