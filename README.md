# aun

日本語と英語を切り替えずに打てて、使うほど自分の癖に合っていく、WindowsとMac用の日本語入力（IME）です。

名前は「阿吽の呼吸」から取りました。

> [!NOTE]
> Windows向けに **aun Rust** と **aun Blood** の2つの版を提供しています。Mac版はまだありません。学習は、直した語をすぐ覚えるところまでです。

## Windowsで試す

1. [最新のリリース](https://github.com/numachang/aun/releases/latest)から、次のどちらかのインストーラーをダウンロードする（1つ約360MB）。両方を同じPCに入れてもよい。迷ったらaun Rustを選ぶ
2. インストーラーを開く。管理者の許可が要る。署名がないので、Windowsが警告を出すことがあり、発行元は「不明」と出る
3. **Windowsキー＋スペース**で、aunに切り替える。Microsoft IMEもそのまま残る

| 版 | 特徴 | インストーラー |
| --- | --- | --- |
| aun Rust | 32ビットと64ビットでRust製の変換コアを使います。 | `aun-<版>-setup.exe` |
| aun Blood | AVX2対応PC向け。64ビットの入力処理、変換、モデルの推論をBloodで行います。 | `aun-blood-<版>-setup.exe` |

モデル設定、学習記録、任意の打ち直し記録は版ごとに独立しています。両方を入れると辞書とモデルは2組になり、モデルの常駐プロセスも2つ動きます。片方ずつ更新やアンインストールができます。設定は、タスクトレイのアイコンをクリックすると変えられます。新しい版が公開されると、同じアイコンが知らせ、確かめてから更新します。

消すときは、Windowsの設定の「インストールされているアプリ」から消します。Arm版のWindowsには対応していません。

インストーラーは[自分で作る](docs/development.md#インストーラー)こともできます。ふだんのPCに入れる前に、[Windowsサンドボックスで試す](docs/windows-trial.md)こともできます。[速度比較](eval/model-wait.md)では、起動、連続打鍵、即時変換、即時確定の中央値とp95を測っています。

## 特徴

- **日英の切り替えが要らない**: 日本語と英語の区切りを、かな漢字変換と同時に判定します。
- **速く、結果がぶれない**: 同じ文脈、同じ読み、同じ学習状態なら、いつも同じ変換結果になります。
- **文脈で変換する**: 隣の単語、少し離れた単語、最近の話題を見て、「会う」と「合う」のような同音異義語を選びます。
- **直した操作から学ぶ**: 変換を直すと、その語はすぐ次の変換に反映されます。
- **手が止まっている間に育つ**: 入力の隙間に修正の履歴を分析し、辞書を少しずつ改善します。打鍵があればすぐ中断します。

AIは、候補が僅差のときの採点と、隙間時間の分析だけに使います。文章の生成はさせません。

## 構成

Windowsでは、登録と更新時の版切り替えに共通のRust製入口DLLを使います。Blood版の32ビットアプリでは、Rust製の入力サービスが64ビットのBlood製変換ワーカーを呼びます。どちらの版も、常駐モデルが応答しなければ辞書だけで変換します。

```mermaid
flowchart TD
    rust["aun Rust<br>Windows TSF"] --> r["変換コア（Rust）"]
    blood["aun Blood<br>Windows TSF"] --> b["変換コア（Blood）"]
    r <-->|採点・学習記録| rm["Rust版の常駐モデル"]
    b <-->|採点・学習記録| bm["Blood版の常駐モデル"]
```

リポジトリは、版ごとの部分と、両方の版で使う部分に分けています。

| フォルダー | 中身 |
| --- | --- |
| `rust/` | Rust版。変換コアは`core/`、Windowsの入力サービスと常駐モデルは`windows/`。Blood版の32ビットアプリ向けのDLLも、ここから作る |
| `blood/` | Blood版。変換コアは`core/`、モデルの推論は`model/`、Windowsの入力サービスは`windows/` |
| `windows/` | 両方の版で使う、Windows向けの部分。入口DLLは`entry/`、タスクトレイと設定の窓は`tray/`、アイコンは`icons/`、インストーラーは`setup/` |
| `eval/` | 評価用の文例と、測った結果 |
| `scripts/` | 変更前と変更後を比べる道具 |

詳しい仕様は[docs/spec.md](docs/spec.md)に、Windows版の入力部分の設計は[docs/windows.md](docs/windows.md)にあります。

変換コアは自作します。辞書と単語のコストは[Mozc](https://github.com/google/mozc)のデータを、足りない人名と固有名詞は[mozcdic-ut-personal-names](https://github.com/utuhiro78/mozcdic-ut-personal-names)と[SudachiDict](https://github.com/WorksApplications/SudachiDict)のデータを、小型AIモデルは[zenz-v3.1](https://huggingface.co/Miwa-Keita/zenz-v3.1-small-gguf)を利用します。

## ロードマップ

- [x] [評価用の文例](eval/README.md)を集める（同音異義語と日英混在を含む100〜200文）
- [x] コマンドラインで動く変換コアを試作する
- [x] 小型AIモデルの有無で、正解率と速度を比べる
- [x] 既存のIMEと同じ文例で比べる
- [ ] Mac版
- [x] Windows版（Rust版とBlood版）

## 開発

開発環境の準備は[開発手順](docs/development.md)を参照してください。
