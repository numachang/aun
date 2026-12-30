---
extends: opening-a-pr, babysit, session-pickup, shipping
when: Apply to every aun PR submission, update, push, ready transition, follow-up, resume or merge, including tasks that never mention reviews.
---

# Codexの2つのレビューを確認する

- **In** "Open PRs ready" ドラフトを明示的に頼まれたときは、ドラフトで作る。
- **After** "Opening a PR does not start a babysit." PRを作ったら、頼まれていなくても、すぐに下の手順を始める。
- **After** "Declare the mode in your first line" 下の手順を実行するのは`drive`のときだけにする。`check`は読み取りだけ、`threads-only`はスレッドの対応だけにする。
- **After** "Reconstruct operational state." PRの今の状態を取り直し、続きの作業を頼まれていれば下の手順を再開する。
- **Before** "Land only the contiguous verified run rooted at the bottom." すべてのPRで、下の手順の完了を条件にする。差分が同じでも、別のコミットの結果は使わない。

## 手順

PRを作ったとき、ドラフトを解除したとき、作業を再開したとき、公開中のPRに**pushするたび**に行う。状況を聞かれただけのときは、今の状態を報告して終える。投稿もpushもしない。

1. **PRの今の状態を見る。** 依頼を投稿するエージェントは、1つのPRにつき1つに決める。次のコマンドで状態を取り、pushしたコミットがGitHubの`headRefOid`に出るまで待つ。閉じたPRとマージ済みのPRでは何もしない。ドラフトは、解除されるまでレビューを頼まない。

   ```sh
   gh pr view <番号> --json state,isDraft,headRefOid,comments,reviews,statusCheckRollup
   ```

2. **足りないレビューだけを頼む。** Code ReviewとSecurity Reviewは、コミットごとに別々に数える。自動で始まったレビューも数に入れる。依頼済み、実行中、完了済みのものは頼み直さない。失敗したものや始まらないものは、リンクを添えて報告し、原因を調べてから再依頼する。投稿の直前に、`headRefOid`と既存の依頼をもう一度確認する。

   依頼は、種類ごとに別のコメントにする。余計な文字があると別のレビューが始まることがあるため、本文は次の1行だけにする。

   | 種類 | コメントの全文 |
   | --- | --- |
   | Code Review | `@codex review` |
   | Security Review | `@codex security review` |

3. **結果を待って読む。** 両方のレビューと、あればCIが終わるまで確認する。概要と行ごとの指摘の両方を読む。リアクションが付いただけでは完了としない。pstackの内部レビューも代わりにならない。Security Reviewは、指摘がないとPRに何も投稿しないことがある。そのときはCodexのタスクの状態を見て、完了を確認する。

4. **指摘に対応する。** PRの目的に照らして、1件ずつ妥当か判断する。範囲内の正しい指摘は、修正を任されていれば直し、pushして1へ戻る。採用しない指摘には理由を返す。範囲が広がる変更は、先にユーザーに確認する。5周しても指摘が残るときは、残りを報告して指示を待つ。

5. **完了を報告する。** もう一度`headRefOid`を確認し、変わっていれば1へ戻る。PRのURL、コミット、CI、2つのレビューの結果、残った指摘を報告する。完了と言えるのは、そのコミットで両方のレビューが成功し、未対応の指摘がなく、CIがあれば成功しているときだけである。

マージは、そのPRについてユーザーから明示的に頼まれたときだけ行う。直前に`headRefOid`を確認し、`gh pr merge --match-head-commit <コミット>`を使う。
