# pstackを使う

[pstack](https://github.com/michael-denyer/pstack-claude)は、設計、実装、レビューの進め方をまとめたプラグインです。Claude CodeとCodexの両方で、同じコミットに固定して使います。

初回の設定は[開発手順](../development.md#使う前に)を参照してください。

## 使い方

複数ファイルの変更、設計の判断、原因不明のバグなどは、自動で`poteto-mode`に振り分けられます。直接呼ぶときは、Claude Codeでは`/pstack:poteto-mode`、Codexでは`$pstack:poteto-mode`です。

## PRのレビュー

PRを作るかpushするたびに、GitHub上のCodexでCode ReviewとSecurity Reviewを受けます。手順は[codex-reviews.md](../../.agents/playbooks/codex-reviews.md)にあり、エージェントがこれに従って依頼と確認をします。GitHubのブランチ保護ではないので、手作業のマージは止まりません。

使う前に、リポジトリの管理者が次の準備をします。

1. [Codexのコードレビュー設定](https://chatgpt.com/settings/code-review)で、このリポジトリを接続する
2. Security Reviewを使えるプランか確認する（[対象のプランと設定](https://learn.chatgpt.com/docs/security/security-review)）

このリポジトリは公開されているため、PRに投稿された指摘は誰でも読めます。

`.agents/playbooks/`には、手順書だけを置きます。pstackは、このフォルダーのMarkdownをすべて手順書として扱います。

## 更新

次の2つのファイルの`sha`を、同じコミットに揃えて変更します。

- `.claude-plugin/marketplace.json`
- `.agents/plugins/marketplace.json`

更新の前に、上流の`plugins/pstack`の差分を読みます。起動フック、実行されるスクリプト、権限を先に見ます。スキルのMarkdownも、エージェントにコマンドを実行させられるため確認の対象です。

更新後は、リポジトリのルートで次を実行します。`<plugin>`は、`claude plugin list --json`の`installPath`に置き換えます。エラーが出たら、手順書が引用しているpstackの文を新しい版に合わせます。

```sh
node "<plugin>/skills/poteto-mode/scripts/check-playbooks.mjs"
```
