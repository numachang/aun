# aun

日本語と英語を切り替えずに打てる、WindowsとMac用の日本語入力（IME）。目指す姿と構成は[README](README.md)を参照。仕様の正本は[docs/spec.md](docs/spec.md)で、仕様を決めたり変えたりしたらここを直す。

開発作業には、Claude CodeでもCodexでも[pstack](docs/agents/pstack.md)を使う。初回の設定は[開発手順](docs/development.md)にある。

PRの作成、更新、push、再開、マージでは、小さな変更でも、pstackが使えなくても、[Codexレビューの手順](.agents/playbooks/codex-reviews.md)に従う。今のコミットで、Code ReviewとSecurity Reviewの**両方**の完了が必要。マージは頼まれたときだけ行う。

当面、変換や入力の変更は、Rust版とBlood版の両方に入れる。片方だけにするときは、理由をPRに書く。

コードを書くときは、不要な構造を増やさない。

- 新しく書く前に、同じ判断をする処理を探す。失敗したときの扱いまで合えば、それを使う。
- 置き換えたら、使う人がいなくなった処理、型、テストを同じPRで消す。古いデータや別のプロセスが使っていないかを先に確かめる。
- 値、引数、トレイト、共通化は、今使う場所があるときだけ足す。
- 別の場所へ移すときは、移した先で要る振る舞いを、呼び出す側から決める。

リファクタリングの調査、Issueの作成、実施、再評価は、[リファクタリングの手順](.agents/playbooks/refactoring.md)に従う。頼まれた範囲だけを行う。
