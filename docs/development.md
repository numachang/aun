# 開発手順

## 使う前に

開発作業には、Claude CodeかCodexで[pstack](agents/pstack.md)を使います。cloneまたはworktreeを作るたびに、使う方のツールを設定します。コマンドはリポジトリのルートで実行します。

pstackは起動時にフックを実行します。フォルダーを信頼する前に、`.claude/`、`.codex/`と、2つの`marketplace.json`の内容を確認してください。

### Claude Code

1. マーケットプレイスを登録する

   ```sh
   claude plugin marketplace add ./ --scope local
   ```

2. pstackを入れる

   ```sh
   claude plugin install pstack@aun --scope project
   ```

3. `poteto-mode`とSessionStartフックがあることを確認する

   ```sh
   claude plugin details pstack@aun
   ```

4. 新しいセッションを始める

### Codex

1. ルートで`codex`を起動し、フォルダーを信頼する。信頼するまで、pstackは一覧に出ない
2. 別のターミナルで、`pstack@aun`の`installed`と`enabled`が`true`か確認する

   ```sh
   codex plugin list --available --json --marketplace aun
   ```

3. `installed`が`false`なら入れる

   ```sh
   codex plugin add pstack@aun
   ```

   このコマンドは`~/.codex/config.toml`にも`[plugins."pstack@aun"]`を追加する。有効にする設定はリポジトリの`.codex/config.toml`にあるので、追加された項目だけを消す

4. Codexの`/hooks`で、pstackのSessionStartフックの内容を確認して承認する
5. 新しいセッションを始める

Codex 0.180.0では、`/plugins`を開くと「This conversation is unavailable」と出て、その会話に入力できなくなることがあります（[openai/codex#69145](https://github.com/openai/codex/issues/69145)）。その場合は新しいセッションを始めます。`/plugins`の画面が必要なときは、`codex --no-daemon`で起動します。

### 必要なツール

- [GitHub CLI](https://cli.github.com/)（`gh`）: PRやCIの確認に使う
- [mise](https://mise.jdx.dev/): [mise.toml](../mise.toml)で指定した版のツールを、このリポジトリだけで有効にする

`mise.toml`のツールは、リポジトリのルートで入れます。今あるのは、pstackのPR監視に使うBunだけです。

```sh
mise trust
mise install
```
