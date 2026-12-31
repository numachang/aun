# aun

日本語と英語を切り替えずに打てて、使うほど自分の癖に合っていく、WindowsとMac用の日本語入力（IME）です。

名前は「阿吽の呼吸」から取りました。

> [!NOTE]
> 試作の段階です。Windowsでは、[ビルドして登録すると](docs/windows-trial.md)IMEとして試せます。学習は、直した語をすぐ覚えるところまでです。Mac版は、まだありません。以下は目指している姿で、試作の結果によって変わります。

## 特徴

- **日英の切り替えが要らない**: 日本語と英語の区切りを、かな漢字変換と同時に判定します。
- **速く、結果がぶれない**: 同じ文脈、同じ読み、同じ学習状態なら、いつも同じ変換結果になります。
- **文脈で変換する**: 隣の単語、少し離れた単語、最近の話題を見て、「会う」と「合う」のような同音異義語を選びます。
- **直した操作から学ぶ**: 変換を直すと、その語はすぐ次の変換に反映されます。
- **手が止まっている間に育つ**: 入力の隙間に修正の履歴を分析し、辞書を少しずつ改善します。打鍵があればすぐ中断します。

AIは、候補が僅差のときの採点と、隙間時間の分析だけに使います。文章の生成はさせません。

## 構成

変換はRust製の共通コアが担い、OSごとの部分は薄く保ちます。AIと学習は別プロセスなので、止まっても入力は続けられます。

```mermaid
flowchart TD
    mac["Macの殻<br>Swift / InputMethodKit"] <--> core
    win["Windowsの殻<br>Rust / TSF"] <--> core
    core["共通コア（Rust）<br>日英判定、かな漢字変換、学習の即時反映"]
    core <-->|採点を依頼| model["小型AIモデル<br>僅差の候補を採点"]
    core -->|修正の記録| learner["学習プロセス（低優先度）<br>隙間時間に集計と分析"]
    learner -->|新しい辞書| core
```

詳しい仕様は[docs/spec.md](docs/spec.md)に、Windows版の入力部分の設計は[docs/windows.md](docs/windows.md)にあります。

変換コアは自作します。辞書と単語のコストは[Mozc](https://github.com/google/mozc)のデータを、足りない人名と固有名詞は[mozcdic-ut-personal-names](https://github.com/utuhiro78/mozcdic-ut-personal-names)と[SudachiDict](https://github.com/WorksApplications/SudachiDict)のデータを、小型AIモデルは[zenz-v3.1](https://huggingface.co/Miwa-Keita/zenz-v3.1-small-gguf)を利用します。

## ロードマップ

- [x] [評価用の文例](eval/README.md)を集める（同音異義語と日英混在を含む100〜200文）
- [ ] コマンドラインで動く変換コアを試作する
- [x] 小型AIモデルの有無で、正解率と速度を比べる
- [x] 既存のIMEと同じ文例で比べる
- [ ] Mac版
- [ ] Windows版

## 開発

開発環境の準備は[開発手順](docs/development.md)を参照してください。
