#!/bin/sh
# 変更前と変更後の、正解数と応答時間を比べる。悪くなっていれば、失敗で終わる。
# 使い方: scripts/compare.sh <変更前のフォルダー> <変更後のフォルダー>
# フォルダーには、ビルドしたtarget/release/aunと、aun prepareを済ませたdata/を用意しておく。
set -eu
before=$(cd "$1" && pwd) after=$(cd "$2" && pwd)
cases=$after/eval/public.jsonl
model=$after/data/zenz/zenz-v3.1-xsmall-Q5_K_M.gguf
results=$(mktemp -d)
trap 'rm -rf "$results"' EXIT

run() { (cd "$1" && shift && ./target/release/aun "$@"); }
# 正解の数だけを出す。評価が失敗したら、比べずに止まる。
score() {
  run "$1" eval --summary --model "$model" "$cases" >"$results/eval"
  sed -n 's|^全体: \([0-9][0-9]*\)/[0-9][0-9]*$|\1|p' "$results/eval" | grep . || {
    echo "$1の正解数を読めません。" >&2
    return 1
  }
}

before_score=$(score "$before")
after_score=$(score "$after")
echo "| | 変更前 | 変更後 |"
echo "| --- | --- | --- |"
echo "| 公開の文例の正解（$(grep -c . "$cases")文） | $before_score | $after_score |"
echo
failed=0
if [ "$after_score" -lt "$before_score" ]; then
  echo "正解が減りました。"
  echo
  failed=1
fi

if ! { run "$before" 2>&1 || true; } | grep -q '^  aun bench'; then
  echo "変更前にaun benchがないので、応答時間は比べません。"
  run "$after" bench --model "$model" "$cases"
  exit "$failed"
fi
# 測るたびに揺れる分を見込み、2割と0.05ミリ秒の両方を超えて遅くなったときだけ失敗にする。
# モデルの採点は複数のスレッドで動き、同じ版でも2割ほど揺れるので、5割までは許す。
table() {
  awk -F '\t' '
    { side = FILENAME ~ /before$/ ? "before" : "after"
      if (!($1 in seen)) { seen[$1] = 1; names[++count] = $1 }
      for (i = 2; i <= 4; i++)
        if (!((side, $1, i) in best) || $i < best[side, $1, i]) best[side, $1, i] = $i }
    END {
      split(" 中央値 95% 最大", label, " ")
      print "| 応答時間（ミリ秒） | 変更前 | 変更後 | 比 |"
      print "| --- | --- | --- | --- |"
      for (n = 1; n <= count; n++)
        for (i = 2; i <= 4; i++) {
          old = best["before", names[n], i]; new = best["after", names[n], i]
          limit = names[n] == "モデルの採点" ? 1.5 : 1.2
          slow = i < 4 && new > old * limit && new - old > 50
          if (slow) failed = 1
          printf "| %s（%s） | %.2f | %.2f | %.2f%s |\n", names[n], label[i - 1],
            old / 1000, new / 1000, old ? new / old : 1, slow ? " 遅い" : ""
        }
      exit failed
    }' "$results/before" "$results/after"
}

# マシンの速さが途中で変わっても差が出ないように、交互に測り、それぞれの一番速い回を比べる。
# ほかの処理が重なると遅く見えるので、遅いときは測り足し、本当に遅いかを確かめる。
for round in 1 2 3 4 5 6 7 8; do
  run "$before" bench --model "$model" "$cases" >>"$results/before"
  run "$after" bench --model "$model" "$cases" >>"$results/after"
  if [ "$round" -ge 2 ] && table >"$results/table"; then
    break
  fi
done
cat "$results/table"
echo
if table >/dev/null; then
  echo "応答は遅くなっていません（$round回ずつ測定）。"
else
  echo "応答が遅くなりました（$round回ずつ測定）。"
  failed=1
fi
exit "$failed"
