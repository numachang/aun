#!/bin/sh
# 変更前と変更後に同じ操作をし、1打鍵ごとの表示、候補、コスト、学習などの差を出す。
# 使い方: scripts/keystrokes.sh [--same] <変更前のフォルダー> <変更後のフォルダー>
# --sameを付けると、差があるか、比べられないときに失敗で終わる。付けなければ、差を見せるだけにする。
# フォルダーには、aun prepareを済ませたdata/を用意しておく。
set -eu
must_match=
if [ "$1" = --same ]; then
  must_match=1
  shift
fi
before=$(cd "$1" && pwd) after=$(cd "$2" && pwd)
program=examples/keystrokes.rs
results=$(mktemp -d)

# 比べる道具の違いが差に見えないように、変更前も、変更後の版のプログラムで記録する。
had_program=
if [ -f "$before/$program" ]; then
  had_program=1
  cp "$before/$program" "$results/original.rs"
fi
restore() {
  if [ "$had_program" ]; then cp "$results/original.rs" "$before/$program"; else rm -f "$before/$program"; fi
}
trap 'restore; rm -rf "$results"' EXIT
mkdir -p "$before/examples"
cp "$after/$program" "$before/$program"

build() { (cd "$1" && cargo build --release --locked --quiet --example keystrokes); }
build "$after"
if ! build "$before"; then
  restore
  # 公開APIの形が変わったときは、変更前の版が持つプログラムを使う。
  if [ ! "$had_program" ] || ! build "$before"; then
    echo "変更前の版で記録のプログラムをビルドできないので、打鍵ごとの出力は比べられません。"
    [ ! "$must_match" ]
    exit
  fi
  echo "公開APIが変わったので、変更前は、変更前の版のプログラムで記録しました。"
  echo
fi

run() { (cd "$1" && shift && ./target/release/examples/keystrokes "$@"); }
run "$before" record data "$after/eval/public.jsonl" "$results/before" &
run "$after" record data "$after/eval/public.jsonl" "$results/after"
wait $!
status=0
run "$after" diff "$results/before" "$results/after" || status=$?
[ "$status" -eq 0 ] || { [ "$status" -eq 1 ] && [ ! "$must_match" ]; }
