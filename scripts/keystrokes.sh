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
before=$(cd "$1" && pwd)
after=$(cd "$2" && pwd)
# 比べるプログラムの場所。昔の版では、変換コアが一番上にあった。
program_in() { if [ -d "$1/rust/core" ]; then echo "$1/rust/core/examples/keystrokes.rs"; else echo "$1/examples/keystrokes.rs"; fi; }
before_program=$(program_in "$before")
after_program=$(program_in "$after")
results=$(mktemp -d)

# 比べる道具の違いが差に見えないように、変更前も、変更後の版のプログラムで記録する。
had_program=
if [ -f "$before_program" ]; then
  had_program=1
  cp "$before_program" "$results/original.rs"
fi
restore() {
  if [ "$had_program" ]; then cp "$results/original.rs" "$before_program"; else rm -f "$before_program"; fi
}
trap 'restore; rm -rf "$results"' EXIT
trap 'exit 130' INT TERM HUP
mkdir -p "$(dirname "$before_program")"
cp "$after_program" "$before_program"

build() { (cd "$1" && cargo build --release --locked --quiet --target-dir target --example keystrokes); }
cannot_compare() {
  echo "$1ので、打鍵ごとの出力は比べられません。"
  [ ! "$must_match" ] || exit 1
  exit 0
}

[ ! "$must_match" ] || echo "差があれば失敗にします。"
build "$after"
if ! build "$before"; then
  restore
  # 公開APIの形が変わったときは、変更前の版が持つプログラムを使う。
  if [ ! "$had_program" ] || ! build "$before"; then
    cannot_compare "変更前の版で記録のプログラムをビルドできない"
  fi
  echo "公開APIが変わったので、変更前は、変更前の版のプログラムで記録しました。"
fi
echo

run() { (cd "$1" && shift && ./target/release/examples/keystrokes "$@"); }
run "$before" record data "$after/eval/public.jsonl" "$results/before" &
run "$after" record data "$after/eval/public.jsonl" "$results/after"
wait $!
status=0
run "$after" diff "$results/before" "$results/after" || status=$?
case $status in
  0) ;;
  1) [ ! "$must_match" ] ;;
  *) cannot_compare "2つの記録の操作が違う" ;;
esac
