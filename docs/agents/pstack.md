# pstackを使う

[pstack](https://github.com/michael-denyer/pstack-claude)は、設計、実装、レビューの進め方をまとめたプラグインです。Claude CodeとCodexの両方で、同じコミットに固定して使います。

初回の設定は[開発手順](../development.md#使う前に)を参照してください。

## 使い方

複数ファイルの変更、設計の判断、原因不明のバグなどは、自動で`poteto-mode`に振り分けられます。直接呼ぶときは、Claude Codeでは`/pstack:poteto-mode`、Codexでは`$pstack:poteto-mode`です。

## 更新

次の2つのファイルの`sha`を、同じコミットに揃えて変更します。

- `.claude-plugin/marketplace.json`
- `.agents/plugins/marketplace.json`

更新の前に、上流の`plugins/pstack`の差分を読みます。起動フック、実行されるスクリプト、権限を先に見ます。スキルのMarkdownも、エージェントにコマンドを実行させられるため確認の対象です。
