# 評価用の文例

変換の正解率を測るための文例です。変換コアを変えたときに、前後の正解率を比べます。

| 置き場所 | 内容 | 公開 |
| --- | --- | --- |
| [public.jsonl](public.jsonl) | このリポジトリのために作った文。変換の調整に使う | する |
| [holdout.jsonl](holdout.jsonl) | 同じく作った文。調整には使わず、仕上げの測定だけに使う | する |
| `local/*.jsonl` | 実際の文章から取った手元用の文 | しない（`.gitignore`で除外） |

実際の文章から取った文は、一部を書き換えても公開用のファイルに入れません。

変換の数値や規則は、`public.jsonl`だけを見て決めます。`holdout.jsonl`は変更の仕上げに1回だけ、`--summary`を付けて測り、正解数だけを見ます。間違えた文に合わせて直すと、初めて見る文での正解率が分からなくなるためです。

## 形式

UTF-8のJSONLで、1行が1文です。4つの項目はすべて必須です。

```json
{"keys":"sakewonomu.","context":"","expected":"酒を飲む。","tags":["ambiguous","homophone"]}
```

| 項目 | 型 | 内容 |
| --- | --- | --- |
| `keys` | 文字列 | 打鍵した文字。大文字と記号も打ったとおりに書く |
| `context` | 文字列 | カーソルの直前にある確定済みの文章。なければ`""` |
| `expected` | 文字列 | 正解。`context`は含めない |
| `tags` | 文字列の配列 | 分類。1つ以上 |

### 分類

当てはまるものをすべて付けます。

| 値 | 意味 |
| --- | --- |
| `homophone` | 同音異義語を、前後の語や文脈で選ぶ |
| `mixed` | 日本語と英語が混ざる |
| `ambiguous` | `made`や`sake`のように、英語ともローマ字とも読める綴りを含む |
| `n-reading` | `kinen`（記念、禁煙）のように、「ん」の読み方が綴りだけでは決まらない |
| `clue-adjacent` | 正解を選ぶ手がかりが、隣の語にある |
| `clue-distant` | 手がかりが、同じ文の離れた語にある |
| `clue-context` | 手がかりが、直前の文脈（`context`）だけにある |

## 文例の決まり

- 何も学習していない状態で変換し、`expected`と完全に一致したら正解とする。ただし、IMEが日本語と英語の間に自動で入れた半角の空白は、比べる前に取り除く。
- 正しい書き方が2通り以上ある文は避ける。
- 英語は、打ったとおりの大文字と小文字を正解にする。日本語との間に空白は入れない。
- `,`は`、`、`.`は`。`、`-`は`ー`を正解にする。ただし、日本語がなく英語がある文の`,`と`.`は、打ったとおりにする。
- `keys`には、空白として打ったSpaceだけを書く。変換や候補選びのキーは書かない（[キー操作](../docs/spec.md#キー操作)）。
- 「ん」は、`n`と`nn`のどちらで打ってもよい（[読み方](../docs/spec.md#ん)）。
- 公開用のローマ字はヘボン式にする。`local/`では、実際の打ち方をそのまま書く。

## 同音異義語の問題集

自作の文例は数が少ないので、同音異義語は公開の問題集[ja-homophone-bench](https://github.com/mtgto/ja-homophone-bench)でも測ります。前の文章と読みから、正しい漢字を選ぶ問題です。次のコマンドは、問題集を`data/homophones/`に取得し、モデルなしとモデルありで変換して、正解数の表を出します。打鍵に直せない問題と、選択肢が1つしかない問題は除きます。

```sh
uv run eval/homophones.py
```

標準のモデルは`xsmall`です。ほかのモデルは`--model`で指定します。1問ごとの変換結果は`data/homophones/results/`に残ります。

変換結果が、正解の語で終われば正解とします。2026年12月31日の結果は次のとおりです。

| | `ijidokun`（1,117問） | `wikipedia`（1,212問） |
| --- | --- | --- |
| aun（モデルなし） | 696（62.3%） | 802（66.2%） |
| aun（zenz-v3.1-xsmall） | 682（61.1%） | 878（72.4%） |
| aun（zenz-v3.1-small） | 729（65.3%） | 929（76.7%） |

問題集は再配布せず、実行のたびに同じ版かを確かめて使います。出典とライセンスは次のとおりです。

- `ijidokun`は[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/deed.ja)。[「異字同訓」の漢字の使い分け例](https://www.bunka.go.jp/seisaku/bunkashingikai/kokugo/hokoku/pdf/ijidokun_140221.pdf)（文化審議会国語分科会、平成26年2月21日、文化庁）と、so-5699氏による[読みと文脈のデータ](https://github.com/azooKey/AzooKeyKanaKanjiConverter/issues/387)を加工して作られた。
- `wikipedia`は[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/deed.ja)。日本語版Wikipediaの記事を加工して作られた。元の記事は、各行の`title`と`revision`で分かる。
