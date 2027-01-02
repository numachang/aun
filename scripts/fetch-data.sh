#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

mozc_root=https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb
mozc_data=$mozc_root/src/data
mozc=$mozc_data/dictionary_oss
mozc_symbols=$mozc_data/symbol/symbol.tsv
scowl=https://downloads.sourceforge.net/wordlist/scowl-2020.12.07.tar.gz
nwc=https://s3-ap-northeast-1.amazonaws.com/nwc2010-ngrams/word/over99
chive=chive-1.3-mc90
chive_url=https://sudachi.s3-ap-northeast-1.amazonaws.com/chive/$chive.tar.gz
usage=https://raw.githubusercontent.com/hiroyuki-komatsu/japanese-usage-dictionary/38d34621238afe66e8e669ff0a37bc84039b6b93
wiktionary=https://kaikki.org/jawiktionary/raw-wiktextract-data.jsonl.gz
jmdict=https://github.com/scriptin/jmdict-simplified/releases/download/3.6.2%2B20261228215504/jmdict-eng-3.6.2%2B20261228215504.json.tgz
mozc_ut=https://raw.githubusercontent.com/utuhiro78
personal_names=$mozc_ut/mozcdic-ut-personal-names/c2e80bb45d14fb546dc46c8b414662c1eeb73bf5/mozcdic-ut-personal-names.txt.bz2
sudachidict=$mozc_ut/mozcdic-ut-sudachidict/13129ddebe1cb8eabb63feccbe157adec4e1de01/mozcdic-ut-sudachidict.txt.bz2
sudachi_licenses=https://raw.githubusercontent.com/WorksApplications/SudachiDict/97e2c9ee4a83aeb5f2265b1ff3137fd07def7d37
zenz=https://huggingface.co/Miwa-Keita/zenz-v3.1
zenz_xsmall=$zenz-xsmall-gguf/resolve/5c0c4db8c8cc66a6ef01520475bebd56b41f6236/ggml-model-Q5_K_M.gguf
zenz_small=$zenz-small-gguf/resolve/ddf6e44b2e05ab7ea9a3e31559c5e7948761365c/ggml-model-Q5_K_M.gguf

for command in xz bzip2; do
  if ! command -v "$command" >/dev/null; then
    echo "${command}が見つかりません。入れてから、もう一度実行してください（Macではbrew install $command）" >&2
    exit 1
  fi
done

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

fetch() {
  checksum=$1 file=$2 url=$3
  if ! echo "$checksum  $file" | sha256 -c - >/dev/null 2>&1; then
    curl -sfL --retry 3 "$url" -o "$file"
    echo "$checksum  $file" | sha256 -c -
  fi
}

mkdir -p data/mozc data/scowl data/nwc data/chive data/zenz data/usage data/wiktionary data/jmdict data/names
pids=
fetch 07aa59453223ecbff74739b5219da7bfdc6a3691a6f8a13a56fc2d4d509432c5 data/mozc/connection_single_column.txt "$mozc/connection_single_column.txt" & pids="$pids $!"
fetch 5b81c3daccdb4cd61606d61f136ed1f553df64ffde3f3ebcb586e389fb298f83 data/mozc/dictionary00.txt "$mozc/dictionary00.txt" & pids="$pids $!"
fetch 1cc98c17fb138adacfa380074519923b3509fa6b153eb2bb71ca0889e090c80a data/mozc/dictionary01.txt "$mozc/dictionary01.txt" & pids="$pids $!"
fetch 5541d559213a80dfd63c81b1e6976f20d5321342103cdb1e3b8aeb727fb4f99f data/mozc/dictionary02.txt "$mozc/dictionary02.txt" & pids="$pids $!"
fetch 2f40116c3fc09edea0989f2856f556a34d25f1cc239b56e7243e175c30290a8f data/mozc/dictionary03.txt "$mozc/dictionary03.txt" & pids="$pids $!"
fetch 1b08889c527afc3dad403f89452d1fc60187fed8131eb1101ffadb0ecb82bc9a data/mozc/dictionary04.txt "$mozc/dictionary04.txt" & pids="$pids $!"
fetch 614b4b8246173e68d80bfaae897dfb4990eac3ee9c8bb2eedc3c1f2a3d681d00 data/mozc/dictionary05.txt "$mozc/dictionary05.txt" & pids="$pids $!"
fetch f22dd6184e46e49ec302b42746626af3d4e0ecd269b3b96316e57343af777c34 data/mozc/dictionary06.txt "$mozc/dictionary06.txt" & pids="$pids $!"
fetch d05ecfb3d4e4ae721637dba56ff63057255ebb8e350b0e2996796df9323a5755 data/mozc/dictionary07.txt "$mozc/dictionary07.txt" & pids="$pids $!"
fetch b5446c22b68efed2f8b070abd8b127d352a74c21398e59ab40dbf5b4f8ae8906 data/mozc/dictionary08.txt "$mozc/dictionary08.txt" & pids="$pids $!"
fetch 1258bf824c44186917a6501884f336b7c04aad1983e7d7e60573800ef39aa886 data/mozc/dictionary09.txt "$mozc/dictionary09.txt" & pids="$pids $!"
fetch bc68b032a195f203dccba6f95667424199ba9b185fee2be64eeaa959253c097a data/mozc/symbol.tsv "$mozc_symbols" & pids="$pids $!"
fetch cd469564e1cc4e5ec4dc4035cde38568e86da4528849ca7374c96bf628160572 data/mozc/emoji_data.tsv "$mozc_data/emoji/emoji_data.tsv" & pids="$pids $!"
fetch 44cdd923b91ea9199293abecc2762c70c87dbf1e581c027a94c416368d1a648c data/mozc/LICENSE "$mozc_root/LICENSE" & pids="$pids $!"
fetch 6b1de66bc6fa30e0b45dc45b8c8f6c57bd78aff923c261a3efffac8eb86f7bac data/mozc/README.txt "$mozc/README.txt" & pids="$pids $!"
fetch 5587667caa20c4891390c2d42dbb4d5c4c3f41bee77af1457ece3ba23fb859cc data/scowl.tar.gz "$scowl" & pids="$pids $!"
fetch fea1bbc2a72a6b78002ac188d9535c9a7ce1110ae835a22ccd7c4d62c2396d51 data/nwc/2gm-0000.xz "$nwc/2gms/2gm-0000.xz" & pids="$pids $!"
fetch 4da6d9be7864460bd912d3f3f3d9bd4c96a31ec86955beba2686f80284c8a35f data/nwc/2gm-0001.xz "$nwc/2gms/2gm-0001.xz" & pids="$pids $!"
fetch 929e3275e6c0a5be253a00acc1bb872f2631cbbcd5f7db071a5a8bee728e3f33 data/nwc/3gm-0000.xz "$nwc/3gms/3gm-0000.xz" & pids="$pids $!"
fetch a15cdb8dea0be1a750d2591cf352e4af5b0e66981aecc65da33aaa35497a0fab data/nwc/3gm-0001.xz "$nwc/3gms/3gm-0001.xz" & pids="$pids $!"
fetch 7f28de425e11e34d3661be1abd6c2bd2cec2519ada9ea8c5486cc8c8c6cb38c4 data/nwc/3gm-0002.xz "$nwc/3gms/3gm-0002.xz" & pids="$pids $!"
fetch 88bed637e94f05ff1cf80523c79488993b1f202fe854d09477e6602e73de066d data/nwc/3gm-0003.xz "$nwc/3gms/3gm-0003.xz" & pids="$pids $!"
fetch e7a164dbd713ecf1f83b4d902002328a67d1c0aed0d64a55fa0b938130886bb6 data/nwc/3gm-0004.xz "$nwc/3gms/3gm-0004.xz" & pids="$pids $!"
fetch 58e16b2570d7f33c785c35a44bd5414f9e9013603f6153a4091c673496466d78 data/nwc/3gm-0005.xz "$nwc/3gms/3gm-0005.xz" & pids="$pids $!"
fetch 885c7db3b8cd8ad1311ac32eafc874007f45010791b3c1f1e934a2aa0c7d22b0 "data/chive/$chive.tar.gz" "$chive_url" & pids="$pids $!"
fetch 189638370c43292fd54ba5e83854b24887ddd57e8914e19095514e663f60c7f5 data/zenz/zenz-v3.1-xsmall-Q5_K_M.gguf "$zenz_xsmall" & pids="$pids $!"
fetch 4de930c06bef8c263aa1aa40684af206db4ce1b96375b3b8ed0ea508e0b14f6c data/zenz/zenz-v3.1-small-Q5_K_M.gguf "$zenz_small" & pids="$pids $!"
fetch 9a5ff4ab0be399e01e6aeb8637a166d421299f92a3c39df93fab6bcbaf3e68b8 data/usage/usage_dict.txt "$usage/usage_dict.txt" & pids="$pids $!"
fetch 91e74c9b189a60a3f5ba13b4aa28f87f25ee9252a64d547784e72752d089631a data/usage/LICENSE "$usage/LICENSE" & pids="$pids $!"
fetch d2f07cd5df3115ebdf93475378f1495e55eb514bee869c2ffabb14315eb2301b data/jmdict/jmdict-eng.json.tgz "$jmdict" & pids="$pids $!"
fetch fde7081b6ba021d6b3dffcd3f81f82a9cc6811fe62fa18738e9de02f21ee69cc data/names/personal-names.txt.bz2 "$personal_names" & pids="$pids $!"
fetch 1b9555338cc36606a5f497a2f57a0f9b948fa02d8c13d18ee9cfb5c99fb9d86e data/names/sudachidict.txt.bz2 "$sudachidict" & pids="$pids $!"
fetch 725a8776b38e058b185e905594bc9a2437dbf3787df022fffeefedb9a84e4665 data/names/SUDACHI-LEGAL "$sudachi_licenses/LEGAL" & pids="$pids $!"
fetch cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30 data/names/LICENSE-2.0.txt "$sudachi_licenses/LICENSE-2.0.txt" & pids="$pids $!"
for pid in $pids; do wait "$pid"; done

tar xzf data/scowl.tar.gz -C data/scowl --strip-components=1 scowl-2020.12.07/Copyright scowl-2020.12.07/final
tar xzf data/jmdict/jmdict-eng.json.tgz -C data/jmdict jmdict-eng-3.6.2.json
for name in 2gm 3gm; do
  xz -dc "data/nwc/$name"-*.xz >"data/nwc/$name.tmp"
  mv "data/nwc/$name.tmp" "data/nwc/$name"
done
for name in personal-names sudachidict; do
  bzip2 -dc "data/names/$name.txt.bz2" >"data/names/$name.tmp"
  mv "data/names/$name.tmp" "data/names/$name.txt"
done
if [ ! -f "data/chive/$chive.txt" ]; then
  rm -rf data/chive/unpacking
  mkdir data/chive/unpacking
  tar xzf "data/chive/$chive.tar.gz" -C data/chive/unpacking "$chive/LICENSE" "$chive/$chive.txt"
  mv "data/chive/unpacking/$chive/LICENSE" data/chive/LICENSE
  mv "data/chive/unpacking/$chive/$chive.txt" "data/chive/$chive.txt"
  rm -rf data/chive/unpacking
fi
# 配布元が定期的に作り直すので、ハッシュは固定できない。新しくするときは、ja.jsonlを消してから実行する。
if [ ! -f data/wiktionary/ja.jsonl ]; then
  curl -sfL --retry 3 "$wiktionary" -o data/wiktionary/raw.jsonl.gz
  gzip -t data/wiktionary/raw.jsonl.gz
  gzip -dc data/wiktionary/raw.jsonl.gz | grep -F '"lang_code": "ja"' >data/wiktionary/ja.tmp
  mv data/wiktionary/ja.tmp data/wiktionary/ja.jsonl
  rm data/wiktionary/raw.jsonl.gz
fi
echo "data/に辞書を用意しました。続けて aun prepare を実行してください"
