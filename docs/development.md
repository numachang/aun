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
- [rustup](https://rustup.rs/): [rust-toolchain.toml](../rust-toolchain.toml)で指定した版のRustを、このリポジトリだけで有効にする。Windowsでは、Visual StudioのC++ビルドツールも要る
- [mise](https://mise.jdx.dev/): [mise.toml](../mise.toml)で指定した版のツールを、このリポジトリだけで有効にする

`mise.toml`のツールは、リポジトリのルートで入れます。今あるのは、pstackのPR監視に使うBunだけです。

```sh
mise trust
mise install
```

## 変換コアの試作

打鍵列を渡すと変換結果を表示するコマンドです。[仕様](spec.md)のうち、日英の区切りとかな漢字変換をまとめて解く部分だけが動きます。学習は使いません。小型AIモデルは、`--model`を付けたときだけ使います。

1. 辞書、語の並び、単語ベクトル、候補の意味、小型AIモデルを取得する。約1.2GBをダウンロードして、`data/`に約4.5GBを置く。展開に`xz`と`bzip2`を使う（Git Bashには入っている。Macでは`xz`だけ`brew install xz`で入れる）。WindowsではGit Bashで実行する

   ```sh
   sh scripts/fetch-data.sh
   ```

2. 取得した辞書、語の並び、単語ベクトルを、変換で使う約550MBのファイル（`data/aun.dict`）にまとめる。約30秒かかり、メモリを3.5GBほど使う。`convert`と`eval`は、小型AIモデルのほかはこのファイルだけを読む。候補の意味は、別の約4MBのファイル（`data/meanings.tsv`）にまとめる。最初に1回実行し、データを取得し直したときと、「辞書の形式の版が違う」と表示されたときに、もう一度実行する

   ```sh
   cargo run --release -- prepare
   ```

3. 変換する。`--context`で、カーソルの直前にある文章を渡せる

   ```sh
   cargo run --release -- convert kesaPRwomergeshita.
   cargo run --release -- convert --context 冷凍した肉を冷蔵庫に移した。 kaitouwomatteimasu.
   ```

4. [評価用の文例](../eval/README.md)で、正解率と時間を測る

   ```sh
   cargo run --release -- eval eval/public.jsonl
   ```

   `--model`を付けると、僅差の候補を小型AIモデルで選び直す。`convert`でも使える。モデルは、標準の`small`と、小さい`xsmall`の2つがある

   ```sh
   cargo run --release -- eval --model data/zenz/zenz-v3.1-small-Q5_K_M.gguf eval/public.jsonl
   ```

   変更の仕上げには、`--summary`を付けて`eval/holdout.jsonl`を測る。間違えた文は表示されない

   ```sh
   cargo run --release -- eval --summary eval/holdout.jsonl
   ```

   同音異義語は、公開の[問題集](../eval/README.md#同音異義語の問題集)でも測る

   ```sh
   uv run eval/homophones.py
   ```

変更したら、次の3つを通します。辞書がなくても実行できます。Windowsでは、`clippy`と`test`に`--workspace`を付けて、[DLL](#windowsのdll)も確かめます。

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

PRと`main`では、GitHub Actions（[ci.yml](../.github/workflows/ci.yml)）が次を確かめます。

| ジョブ | 内容 |
| --- | --- |
| Windows | 上の3つを`--workspace`で通し、32ビットでもテストする |
| 変換コア | LinuxとMacで、`clippy`と`test`を通す |
| 変更前との比較 | 変更前と変更後の正解数、応答時間、[打鍵ごとの出力](#打鍵ごとの出力を比べる)を、同じマシンで比べる。結果の表は、実行のまとめに出る |

正解数と応答時間は、次のときに失敗にします。

- 公開の文例の正解が減った
- 1打鍵か候補を開く時間の、中央値か95%の値が、2割を超えて遅くなった（モデルの採点は揺れが大きいので、5割）。ただし、0.05ミリ秒以内の差は見逃す

モデルは、軽いxsmallで測ります。応答時間は`aun bench`で測ります。公開の文例を1打鍵ずつ打ち、キーを処理する時間をマイクロ秒で出します。画面に描く時間は含みません。手元で比べるときは、`scripts/compare.sh <変更前のフォルダー> <変更後のフォルダー>`を使います。

### 打鍵ごとの出力を比べる

正解数の合計が同じでも、1文ごとの結果や候補の順は変わっていることがあります。次のコマンドは、変更前と変更後に同じ操作をし、1打鍵ごとの表示、候補、文節と読み、コスト、確定文、学習、モデルに渡す候補などを比べます。

```sh
sh scripts/keystrokes.sh <変更前のフォルダー> <変更後のフォルダー>
```

項目ごとの差の数と、最初に変わった例の入力と操作が出ます。入力は、公開の文例と、[プログラム](../examples/keystrokes.rs)の中の決まった打鍵だけです。乱数の操作も、毎回同じです。この入力で起きない差は分かりません。足りなければ、プログラムに打鍵を足します。

変換の精度や機能を変えるPRでは、差があってもCIは失敗しません。意図した差だけかを、表と例で確かめます。**出力を変えないPR**では、説明に次の1行だけの行を入れます。差があるか、比べられなければ、CIが失敗します。手元では、フォルダーの前に`--same`を付けます。PRを作った後に行を足したときは、次のpushから効きます。

```text
出力の差: なし
```

変更前も、変更後の版のプログラムで記録します。公開APIが変わってビルドできなければ、変更前の版のプログラムを使います。それもないか、2つの版で操作が違えば、比べられないと表示します。

小型AIモデルの採点、応答時間、メモリ、Windowsの画面と文書への書き込みは比べません。

### 辞書とデータ

辞書は配布元から取得し、リポジトリには入れません。日本語は[Mozc](https://github.com/google/mozc/tree/master/src/data/dictionary_oss)、英語は[SCOWL](https://github.com/en-wl/wordlist)のデータです。SCOWLにない技術用語や製品名は、[`src/technical-words.txt`](../src/technical-words.txt)に1行に1つ、正しい大文字と小文字で足し、`aun prepare`で辞書を作り直します。ふつうの英単語でもある名前には、`Slack?`のように`?`を付けます。付けると、打ったとおりの綴りを先に出します。

Mozcにない人名と固有名詞は、次の2つ（どちらもApache-2.0）から足します。読みが短い語は、ふつうの言葉の邪魔になりやすいので足しません。

- [mozcdic-ut-personal-names](https://github.com/utuhiro78/mozcdic-ut-personal-names): 人名。読みが3文字以上の語を足す。
- [mozcdic-ut-sudachidict](https://github.com/utuhiro78/mozcdic-ut-sudachidict): [SudachiDict](https://github.com/WorksApplications/SudachiDict)をMozcの形式に変えたもの。読みが4文字以上の語を、コストを1000上げて足す。

語の並びの頻度は、[日本語ウェブコーパス2010](https://www.s-yata.jp/corpus/nwc2010/ngrams/)の形態素N-gramのうち、頻度100以上の2語と3語の並びです。利用の条件はなく、二次配布も自由です。

単語ベクトルは、[chiVe](https://github.com/WorksApplications/chiVe) 1.3 mc90（Apache-2.0）です。Mozcの辞書か英単語の一覧にある語だけを、長さを1に揃えて8ビット整数にします。

候補の意味は、次の2つから作ります。

- [Japanese usage dictionary](https://github.com/hiroyuki-komatsu/japanese-usage-dictionary)（BSD 2-Clause）: 同音異義語の使い分けのために書かれた約1700語。先に使う。
- [ウィクショナリー日本語版](https://ja.wiktionary.org/)（CC BY-SA 4.0）: [kaikki.org](https://kaikki.org/jawiktionary/)が取り出したデータ。Mozcの辞書にある、漢字を含む語だけを使う。配布元が作り直すので、内容は取得した日で変わる。新しくするときは、`data/wiktionary/ja.jsonl`を消してから取得し直す。

`meanings.tsv`は、出典とライセンスを先頭に書いた、表記の順のテキストです。CC BY-SAのデータを含むので、`aun.dict`には混ぜません。

小型AIモデルは、[zenz-v3.1](https://huggingface.co/Miwa-Keita/zenz-v3.1-small-gguf)のxsmallとsmall（CC BY-SA 4.0）です。

## WindowsのDLL

[Windows版の入力部分](windows.md)は、`windows/`にあります。Windowsだけでビルドできます。

1. 本体のDLL（`aun_windows.dll`）と、Windowsに登録する入口のDLL（`aun_entry.dll`）を、`target/release/`に作る

   ```sh
   cargo build --release -p aun-windows -p aun-entry
   ```

2. テストする。DLLを登録せずに、画面に出ない専用のデスクトップで、本物のTSFの文書に打つ。PCの設定、画面、フォーカスには触れない

   ```sh
   cargo test -p aun-windows -p aun-entry
   ```

本体のDLLは、同じフォルダーの`aun.dict`と`meanings.tsv`を読みます。`aun.dict`がなければ、すべてのキーをアプリに渡します。`meanings.tsv`がなければ、候補の意味を出しません。

小型AIモデルのプログラム（`aun_model.exe`）も、一緒に`target/release/`にできます。同じフォルダーの`model-small.gguf`（small）を読み、終わらせるまで動き続けます。`model.gguf`（xsmall）は、[選んだとき](windows-trial.md#モデルを選ぶ)だけ使います。

Visual C++のランタイムが入っていないPCでも読み込めるように、ランタイムをDLLに含めます（[.cargo/config.toml](../.cargo/config.toml)の`crt-static`）。環境変数`RUSTFLAGS`を使うとこの設定が無視され、DLLのビルドが止まります。

### 32ビットのDLL

32ビットのアプリには、32ビットのDLLが読み込まれます。DLLを変えたら、32ビットでもテストします。

```sh
rustup target add i686-pc-windows-msvc
cargo test --workspace --target i686-pc-windows-msvc
```

### インストーラー

`aun-<版>-setup.exe`を、`target/aun-installer/`に作ります。辞書と小型AIモデルを、先に用意しておきます。PCの設定は変えません。

```powershell
.\windows\setup\installer.ps1
```

- 作るのには[Inno Setup](https://jrsoftware.org/isinfo.php)を使う。スクリプトが決まった版を`target/`にダウンロードし、中身を照合する。PCには入れない。
- できたインストーラーに署名はない。ダウンロードして開くと、Windowsが警告を出すことがある。
- 入れると、設定の「インストールされているアプリ」に載り、そこから消せる。
- データや部品を足したら、[`licenses.txt`](../windows/setup/licenses.txt)と[`licenses.ps1`](../windows/setup/licenses.ps1)にも足す。Rustのライブラリは自動で集まる。

アイコンの絵を変えるときは、[draw.py](../windows/src/icons/draw.py)を直して、作り直します。[uv](https://docs.astral.sh/uv/)と、Windows 11に入っているNoto Sans JPを使います。

```sh
uv run windows/src/icons/draw.py
```

> [!WARNING]
> `regsvr32`でDLLを直接登録しないでください。PCの設定が変わります。実際のアプリで試すときは、[使い捨てのサンドボックスから始める手順](windows-trial.md)に従います。
