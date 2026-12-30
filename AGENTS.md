# aun

日本語と英語を切り替えずに打てる、WindowsとMac用の日本語入力（IME）。目指す姿と構成は[README](README.md)を参照。仕様の正本は[docs/spec.md](docs/spec.md)で、仕様を決めたり変えたりしたらここを直す。

開発作業には、Claude CodeでもCodexでも[pstack](docs/agents/pstack.md)を使う。初回の設定は[開発手順](docs/development.md)にある。

PRの作成、更新、push、再開、マージでは、小さな変更でも、pstackが使えなくても、[Codexレビューの手順](.agents/playbooks/codex-reviews.md)に従う。今のコミットで、Code ReviewとSecurity Reviewの**両方**の完了が必要。マージは頼まれたときだけ行う。
