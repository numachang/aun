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

2. 取得した辞書、語の並び、単語ベクトルを、変換で使う約550MBのファイル（`data/aun.dict`）にまとめる。約30秒かかり、メモリを3.5GBほど使う。`convert`と`eval`は、小型AIモデルのほかはこのファイルだけを読む。候補の意味、英訳、絵文字は、別の約12MBのファイル（`data/meanings.tsv`）にまとめる。最初に1回実行し、データを取得し直したときと、「辞書の形式の版が違う」と表示されたときに、もう一度実行する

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

変更したら、次の3つを通します。辞書がなくても実行できます。Windowsでは、`clippy`と`test`に`--workspace`を付けて、[DLLと設定の窓](#windowsのdllと設定の窓)も確かめます。

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

PRと`main`では、GitHub Actions（[ci.yml](../.github/workflows/ci.yml)）が次を確かめます。

| ジョブ | 内容 |
| --- | --- |
| Windows | 上の3つを`--workspace`で通し、32ビットでもテストする |
| 変換コア | Linuxで、`clippy`と`test`を通す。Macは、Mac版を作り始めるまで止めている |
| 変更前との比較 | 変更前と変更後の正解数、応答時間、[打鍵ごとの出力](#打鍵ごとの出力を比べる)を、同じマシンで比べる。結果の表は、実行のまとめに出る |

正解数と応答時間は、次のときに失敗にします。

- 公開の文例の正解が減った
- 1打鍵か候補を開く時間の、中央値か95%の値が、2割を超えて遅くなった（モデルの採点は揺れが大きいので、5割）。ただし、0.05ミリ秒以内の差は見逃す

モデルは、軽いxsmallで測ります。応答時間は`aun bench`で測ります。公開の文例を1打鍵ずつ打ち、キーを処理する時間をマイクロ秒で出します。画面に描く時間は含みません。手元で比べるときは、`scripts/compare.sh <変更前のフォルダー> <変更後のフォルダー>`を使います。

### Windowsの入力速度を比べる

Windows版の速度を評価するときは、実際のTSF文書で次の4項目の**中央値とp95**を比べます。起動だけが速くなっても、打鍵や確定が遅くなっていないか確認します。CIで行う変換コアの比較とは別に、標準のsmallモデルを動かして実行します。

| 主な指標 | 集計名 | 測る区間 |
| --- | --- | --- |
| 起動 | `startup` | 新しいプロセスで入力DLLの読み込み開始から「k」が文書に入るまで |
| 連続打鍵 | `continuous` | 文の2文字目以降の1打鍵ごとの処理 |
| 即時変換 | `space` | 最後の文字の直後にSpaceを押して候補を開く処理 |
| 即時確定 | `enter` | 候補を開かず最後の文字の直後にEnterで確定する処理 |

1. ホストで `cargo test --release -p aun-windows --features blood --test tsf --no-run` を実行します。出力された試験用exeを `tsf.exe` としてWindowsサンドボックスにコピーします。
2. [比較スクリプト](../eval/tsf.ps1)と、辞書とモデルを含む各パッケージの版別フォルダーもゲストのローカルディスクにコピーします。次の例ではフォルダー名を `rust`、`before`、`after` とします。通常版とパイプが共通なので、aunが動いていない専用ゲスト内で実行します。登録は不要です。

```powershell
.\tsf.ps1 -TestExe .\tsf.exe -Folders .\rust,.\before,.\after -OutputDir .\logs
```

3. 新しく作られた `logs` をホストに戻し、リポジトリのルートで集計します。

```powershell
python eval/tsf.py logs rust before after
```

既定は順序を入れ替えて6周です。周数を変える場合は両方に同じ値を `-Rounds` と `--rounds` で指定します。各版の常駐モデルを順に起動し、各周の前後にモデルの回答が反映されるか確認します。初回の文例を予熱に使います。途中の表示や確定した文章が異なる場合や、測定が欠けた場合は集計を中止します。

[集計結果](../eval/model-wait.md)には件数、中央値、p95、最大値、周別中央値の範囲がミリ秒単位で出ます。p95は全試行を速い順に並べて件数の95%を切り上げた順位です。候補表示後の確定は `confirm`、入力から200 ms待った場合は `space_200` と `enter_200` です。ファイルキャッシュが冷えた起動は[別に測ります](../eval/fast-load.md#標準化後の初回読み込み)。

### 打鍵ごとの出力を比べる

正解数の合計が同じでも、1文ごとの結果や候補の順は変わっていることがあります。次のコマンドは、変更前と変更後に同じ操作をし、1打鍵ごとの表示、候補、文節と読み、コスト、確定文、学習、モデルに渡す候補などを比べます。

```sh
sh scripts/keystrokes.sh <変更前のフォルダー> <変更後のフォルダー>
```

項目ごとの差の数と、最初に変わった例の入力と操作が出ます。入力は、公開の文例と、[プログラム](../rust/core/examples/keystrokes.rs)の中の決まった打鍵だけです。乱数の操作も、毎回同じです。この入力で起きない差は分かりません。足りなければ、プログラムに打鍵を足します。

変換の精度や機能を変えるPRでは、差があってもCIは失敗しません。意図した差だけかを、表と例で確かめます。**出力を変えないPR**では、説明に次の1行だけの行を入れます。差があるか、比べられなければ、CIが失敗します。手元では、フォルダーの前に`--same`を付けます。PRを作った後に行を足したときは、次のpushから効きます。

```text
出力の差: なし
```

変更前も、変更後の版のプログラムで記録します。公開APIが変わってビルドできなければ、変更前の版のプログラムを使います。それもないか、2つの版で操作が違えば、比べられないと表示します。

小型AIモデルの採点、応答時間、メモリ、Windowsの画面と文書への書き込みは比べません。

### Rust版とBlood版を照合する

CIの「Blood版」は、Bloodのソースをビルドしてテストし、Rust版と照合します。公開の文例を1打鍵ずつ打ち、候補、表示、直した語の学習、小型AIモデル（xsmall）の選択が1つでも違えば失敗します。変換や入力の変更は、同じPRで両方の版に入れます。

失敗したときは、違いが出た打鍵と、両版の値がログに出ます。`left`がRust版、`right`がBlood版です。手元で動かす方法は[Blood版を試す](#blood版を試す)にあります。

速さ、標準のモデル（small）、32ビットのアプリ、VNNI向けのビルドは、CIでは確かめません。

### 辞書とデータ

辞書は配布元から取得し、リポジトリには入れません。日本語は[Mozc](https://github.com/google/mozc/tree/master/src/data/dictionary_oss)、英語は[SCOWL](https://github.com/en-wl/wordlist)のデータです。SCOWLにない技術用語や製品名は、[`rust/core/src/technical-words.txt`](../rust/core/src/technical-words.txt)に1行に1つ、正しい大文字と小文字で足し、`aun prepare`で辞書を作り直します。ふつうの英単語でもある名前には、`Slack?`のように`?`を付けます。付けると、打ったとおりの綴りを先に出します。

Mozcにない人名と固有名詞は、次の2つ（どちらもApache-2.0）から足します。読みが短い語は、ふつうの言葉の邪魔になりやすいので足しません。

- [mozcdic-ut-personal-names](https://github.com/utuhiro78/mozcdic-ut-personal-names): 人名。読みが3文字以上の語を足す。
- [mozcdic-ut-sudachidict](https://github.com/utuhiro78/mozcdic-ut-sudachidict): [SudachiDict](https://github.com/WorksApplications/SudachiDict)をMozcの形式に変えたもの。読みが4文字以上の語を、コストを1000上げて足す。

語の並びの頻度は、[日本語ウェブコーパス2010](https://www.s-yata.jp/corpus/nwc2010/ngrams/)の形態素N-gramのうち、頻度100以上の2語と3語の並びです。利用の条件はなく、二次配布も自由です。

単語ベクトルは、[chiVe](https://github.com/WorksApplications/chiVe) 1.3 mc90（Apache-2.0）です。Mozcの辞書か英単語の一覧にある語だけを、長さを1に揃えて8ビット整数にします。

候補の意味は、次の2つから作ります。

- [Japanese usage dictionary](https://github.com/hiroyuki-komatsu/japanese-usage-dictionary)（BSD 2-Clause）: 同音異義語の使い分けのために書かれた約1700語。先に使う。
- [ウィクショナリー日本語版](https://ja.wiktionary.org/)（CC BY-SA 4.0）: [kaikki.org](https://kaikki.org/jawiktionary/)が取り出したデータ。Mozcの辞書にある、漢字を含む語だけを使う。配布元が作り直すので、内容は取得した日で変わる。新しくするときは、`data/wiktionary/ja.jsonl`を消してから取得し直す。

候補に足す英訳と絵文字は、次の2つから作ります。どちらも、`aun.dict`にある読みや表記と結び付けます。

- [JMdict](https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project)（CC BY-SA 4.0）: [jmdict-simplified](https://github.com/scriptin/jmdict-simplified)がJSONに変えた、版を固定したデータ。aunで変換できる語の、短い英訳だけを使う。
- Mozcの[絵文字の一覧](https://github.com/google/mozc/blob/master/src/data/emoji/emoji_data.tsv)（BSD 3-Clause）

`meanings.tsv`は、出典とライセンスを先頭に書いた、表記の順のテキストです。CC BY-SAのデータを含むので、`aun.dict`には混ぜません。

小型AIモデルは、[zenz-v3.1](https://huggingface.co/Miwa-Keita/zenz-v3.1-small-gguf)のxsmallとsmall（CC BY-SA 4.0）です。

## WindowsのDLLと設定の窓

[Windows版の入力部分](windows.md)は、本体が`rust/windows/`、入口が`windows/entry/`にあります。Windowsだけでビルドできます。

1. 本体のDLL（`aun_windows.dll`）と、Windowsに登録する入口のDLL（`aun_entry.dll`）、[設定の窓](windows.md#設定の窓)（`aun_tray.exe`）を、`target/release/`に作る

   ```sh
   cargo build --release -p aun-windows -p aun-entry -p aun-tray
   ```

2. テストする。DLLを登録せずに、画面に出ない専用のデスクトップで、本物のTSFの文書に打つ。PCの設定、画面、フォーカスには触れない

   ```sh
   cargo test -p aun-windows -p aun-entry -p aun-tray
   ```

本体のDLLは、同じフォルダーの`aun.dict`と`meanings.tsv`を読みます。`aun.dict`がなければ、すべてのキーをアプリに渡します。`meanings.tsv`がなければ、候補の意味、英訳、絵文字を出しません。

小型AIモデルのプログラム（`aun_model.exe`）も、一緒に`target/release/`にできます。同じフォルダーの`model-small.gguf`（small）を読み、終わらせるまで動き続けます。`model.gguf`（xsmall）は、[選んだとき](windows-trial.md#モデルを選ぶ)だけ使います。

Visual C++のランタイムが入っていないPCでも読み込めるように、ランタイムをDLLに含めます（[.cargo/config.toml](../.cargo/config.toml)の`crt-static`）。環境変数`RUSTFLAGS`を使うとこの設定が無視され、DLLのビルドが止まります。

### Blood版を試す

Windows x64で、[辞書とデータ](#辞書とデータ)の手順を済ませます。試験にはAVX2対応のPC、Visual Studio 2022のC++開発ツール、Clang 22.1.6と[Blood 0.0.30](https://github.com/anomalyco/blood/releases/tag/v0.0.30)のWindows x86_64版を使いました。Bloodはライセンスを含めて展開し、`bin` とLLVMの `bin` を `PATH` に加えます。

#### 64ビットの入力サービスと常駐モデルをBloodで動かす

リポジトリのルートで実行します。ビルド時に変換コア、推論、Windows用DLLのテストも走ります。通常のRust版は従来どおり引数なしで作れます。

```powershell
.\windows\setup\package.ps1 -Native
$env:AUN_BLOOD_DIR = (Get-ChildItem target\aun-native-trial\package\aun -Directory -Filter '*-native').FullName
```

試すときは `target\aun-native-trial\aun.wsb` を開きます。Rust版とは登録先が別です。64ビットと32ビットの入口を `blood-edition` 機能付きで作り、Blood版のクラスIDを使います。候補とタスクバーの表示は `native_popup` と `native_mode_button` で確認できます。

AVX-512 VNNI対応のPCでは、次の手順で[推論を高速化した版](../eval/performance.md)も作れます。出力先は `target\aun-vnni-trial` です。`aun_model.exe` だけに `BLOOD_CPU=native` を指定するので、ビルドしたPCと同じ命令を使える環境で試してください。実行時にAVX2版へ切り替わる機能はありません。

```powershell
.\windows\setup\package.ps1 -Native -Vnni
$env:AUN_BLOOD_DIR = (Get-ChildItem target\aun-vnni-trial\package\aun -Directory -Filter '*-native').FullName
```

どちらの `-Native` も[高速読み込み（FastLoad）](../eval/fast-load.md)が標準です。以前の `-FastLoad` は外してください。ビルド時にLLVMの `llvm-readobj` で64ビット入力DLLの依存関係を検査します。Blood 0.0.30の `std.hot` に合わせた[乱数取得処理](../blood/windows/win_random.blood)を含むため、Bloodを更新したときは呼び出しの引数とエラー時の挙動を確認してください。

ホストでは登録せずに[一打目と推論の速度比較](../eval/first-key.md)ができます。TSFの試験は専用の非表示デスクトップで動きます。モデルを起動せず、学習記録のない環境で行います。各コマンドは別のプロセスで実行します。

```powershell
cargo test --release -p aun-windows --features blood --test tsf native_document -- --ignored
cargo test --release -p aun-windows --features blood --test tsf native_reactivate -- --ignored
cargo test --release -p aun-windows --features blood --test tsf native_timing -- --ignored --nocapture
cargo test --release -p aun-windows --features blood --test tsf native_continuous -- --ignored --nocapture
cargo test --release -p aun-windows --features blood --test tsf native_daily -- --ignored --nocapture
cargo test --release -p aun-windows --features blood --test tsf native_fresh -- --ignored --nocapture
cargo run --release --locked --features blood --example compare_blood -- $env:AUN_BLOOD_DIR 6
```

`native_fresh` は同じ手順で通常版や比較版の版別フォルダーも指定できます。1回ごとに新しいプロセスで実行します。`fresh_us` はクラス取得まで、サービス作成と有効化、一打目、合計の順です。`setup_us` は最初の2区間をDLL読み込み、クラス取得、サービス作成、有効化に分けた値です。どちらも単位はマイクロ秒です。

`native_fresh` の `module` 行には、対象DLLが測定開始前と一打目の完了時点で読み込まれていたかが順に出ます。比較時は、試験プログラムが対象DLLを先に読み込んでいないかも確認します。

`native_model` は、同じフォルダーの `aun_model.exe` が標準のsmallで動いているときに限り実行します。インストール済みの同じ版とパイプ名が共通なので、専用のゲスト内で実行してください。

`native_timing` は1文ごとに入力サービスを有効化し、`native_continuous` は同じサービスに12文続けて入力します。`AUN_PREVIOUS_DIR` に変更前の64ビットBlood版の版別フォルダーを絶対パスで指定すると、比較対象を子プロセス版から変更前のDLLに切り替えられます。

高速化前の `aun_model.exe` または `aun_score.exe` を保存してあれば、環境変数 `AUN_PREVIOUS_SCORE` にそのフルパスを設定して `compare_blood` を実行すると3版を比較できます。現在のソースで `-Blood` を作り直すと採点だけは新しい実装になります。

#### 変換と採点を別プロセスで動かす比較版

`-Blood` は移植途中の構成を評価するための指定です。Rust版と同じ登録先を使います。製品として両方を入れる場合は `-Native` を使います。

1. リポジトリのルートからPowerShellで試用版を作ります。Bloodのテストが通ると、実行ファイルと再配布用の `vcruntime140.dll` がパッケージに入ります。

   ```powershell
   .\windows\setup\package.ps1 -Blood
   ```

2. Windowsサンドボックスで試すには、`target\aun-blood-trial\aun.wsb` を開きます。ホストには登録しません。

3. ホストで[公開文例の照合と速度比較](../eval/blood.md)を実行します。最後の `6` を `0` にすると、照合とウォームアップだけを行います。計測中はパッケージを作り直さないでください。

   ```powershell
   $env:AUN_BLOOD_DIR = (Get-ChildItem target\aun-blood-trial\package\aun -Directory -Filter '*-blood').FullName
   cargo run --release --locked --features blood --example compare_blood -- $env:AUN_BLOOD_DIR 6
   ```

4. 画面に出ないTSF文書で、実辞書を使って「公園」を「講演」に変更し、確定まで確かめます。

   ```powershell
   cargo test -p aun-windows --features blood --test tsf blood_commits -- --ignored
   cargo test -p aun-windows --target i686-pc-windows-msvc --features blood --test tsf blood_commits -- --ignored
   ```

### 32ビットのDLL

32ビットのアプリには、32ビットのDLLが読み込まれます。DLLを変えたら、32ビットでもテストします。

```sh
rustup target add i686-pc-windows-msvc
cargo test --workspace --target i686-pc-windows-msvc
```

### インストーラー

[辞書と小型AIモデル](#辞書とデータ)を先に用意します。Blood版には[BloodとLLVM](#blood版を試す)も必要です。次のコマンドで `target/aun-installer/` にRust版の `aun-<版>-setup.exe` とBlood版の `aun-blood-<版>-setup.exe` を作れます。ビルドだけではPCの入力設定は変わりません。

```powershell
.\windows\setup\installer.ps1 -Both
```

引数なしでRust版のみ、`-Native` でBlood版のみを作れます。Blood版のインストーラーはAVX2向けです。両方を入れたサンドボックスでは、64ビットと32ビットのTSF試験プログラムをそれぞれ `--ignored installed_pair` で実行します。同じスレッドでRust→Blood→Rustと切り替え、入口から本体を呼べることを確認します。続いて片方だけを削除し、もう一方の入力とモデル設定が残ることを確かめます。

- 作るのには[Inno Setup](https://jrsoftware.org/isinfo.php)を使う。スクリプトが決まった版を`target/`にダウンロードし、中身を照合する。PCには入れない。
- できたインストーラーに署名はない。ダウンロードして開くと、Windowsが警告を出すことがある。
- 入れると、設定の「インストールされているアプリ」に載り、そこから消せる。
- データや部品を足したら、[`licenses.txt`](../windows/setup/licenses.txt)と[`licenses.ps1`](../windows/setup/licenses.ps1)にも足す。Rustのライブラリは自動で集まる。

### リリース

公開すると、入っているaunが[新しい版として知らせます](spec.md#更新)。公開した後は、ファイルの差し替えもタグの付け直しもできません（immutable releases）。

1. ルートの[Cargo.toml](../Cargo.toml)の`version`を上げて、`main`にマージする。入っている版は、この番号だけを比べる。
2. `main`で、[インストーラー](#インストーラー)を作れる環境から実行する。両方の版のインストーラーを作り、GitHubに下書きを置く。まだ、ほかの人には見えない

   ```powershell
   .\windows\setup\release.ps1
   ```

3. 下書きのインストーラーを入れて動くことと、変更点の説明を確かめる
4. 公開する

   ```sh
   gh release edit v<版> --draft=false
   ```

### アイコン

アイコンの絵を変えるときは、[draw.py](../windows/icons/draw.py)を直して、作り直します。[uv](https://docs.astral.sh/uv/)と、Windows 11に入っているNoto Sans JPを使います。

```sh
uv run windows/icons/draw.py
```

> [!WARNING]
> `regsvr32`でDLLを直接登録しないでください。PCの設定が変わります。実際のアプリで試すときは、[使い捨てのサンドボックスから始める手順](windows-trial.md)に従います。
