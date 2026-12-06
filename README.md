# hieda-client

日本語の手書き・レシート・印刷物・縦書きを読む OCR の API [Hieda](https://hieda.belayworks.dev) の CLI、Rust ライブラリ、SDK です。

[![CI](https://github.com/belay-works/hieda-client/actions/workflows/ci.yml/badge.svg)](https://github.com/belay-works/hieda-client/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/belay-works/hieda-client)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange?logo=rust)](Cargo.toml)
[![API docs](https://img.shields.io/badge/API-OpenAPI-6BA539?logo=openapiinitiative&logoColor=white)](https://hieda.belayworks.dev/openapi.yaml)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/belayworks)

[English](README.en.md)

- `hieda` は 1 つの実行ファイルで、ファイル・フォルダ・glob をまとめて読めます。MCP サーバーとしても動きます。
- 送る前に位置情報などのメタデータを消し、EXIF の向きを画素に反映し、指定した矩形を黒く塗ります。4 MB を超える画像は、細かい字が潰れない大きさまで縮めて送ります。
- 応答を画像のハッシュで手元にキャッシュするので、同じ画像で二重に課金されません。途中で止まったまとめ読みは同じコマンドで続きから再開できます。
- 出力の形式はテキスト、行ごとの信頼度、JSON、表を HTML で埋め込んだ Markdown、hOCR、ALTO、CSV から選べます。

## インストール

```sh
cargo install --git https://github.com/belay-works/hieda-client hieda-cli --locked
```

Rust 1.85 以上が必要です。タグを打った版では Linux・macOS・Windows の実行ファイルを [Releases](https://github.com/belay-works/hieda-client/releases) に置きます。

## クイックスタート

Hieda の管理画面で API キー(`hieda_live_...`)を発行してから、次を実行します(以前に発行した `jpo_live_...` のキーもそのまま使えます)。

```console
$ export HIEDA_API_KEY=hieda_live_...
$ hieda usage
{"free_remaining":300,"prepaid_remaining":0,"metered_this_month":0}
$ hieda ocr memo.jpg --format lines
0.999	h	買い物メモ
1.000	h	・牛乳 2本
1.000	h	・食パン(6枚切り)
0.985	h	・玉ねぎ 3個
```

## 使い方

```sh
hieda ocr memo.jpg                          # 文字だけ
hieda ocr invoice.jpg --format md           # 読む順のブロック。表は HTML
hieda ocr scans/ --format json --out out/   # 1 枚ずつ out/<名前>.json に書く
hieda ocr 'scans/*.jpg' --format csv > lines.csv
hieda ocr id.jpg --mask 100,200,600,260 --no-retain
hieda prepare id.jpg -o check.jpg --mask 100,200,600,260   # 送る画像だけを書き出す(API は呼ばない)
```

オプションの一覧は `hieda --help` と `hieda <コマンド> --help` で確認できます。

| `--format` | 出力 |
|---|---|
| `text`(既定) | 行の文字を改行でつないだもの |
| `lines` | `信頼度<TAB>h\|v<TAB>文字`(`v` は縦書きの行) |
| `json` | API の応答。位置は元の画像の画素に直す |
| `md` | 読む順の Markdown。表は無害化した HTML(`--layout` を自動で付ける) |
| `hocr` | hOCR。1 行ごとに `ocr_line` |
| `alto` | ALTO 4。1 行ごとに `TextLine` |
| `csv` | `file,index,text,confidence,vertical,x0,y0,x1,y1` |

何枚も読むとき、同時に送る数は `-j` で変えられます(既定 2)。サーバーはアカウントごとに同時 2 件までしか受けないので、それより多くしても速くなりません(超えた分は 429 `too_many_concurrent` を受け、Retry-After のあと送り直します)。`--out` を付けると、書き終えたファイルを `<out>/.hieda-state.jsonl` に記録します。同じコマンドをもう一度実行すると、済んだファイルは飛ばします。

### 設定

API キーは環境変数か TOML の設定ファイルに置きます。設定ファイルの場所は `hieda config` で表示されます(Linux では `~/.config/hieda/config.toml`。`HIEDA_CONFIG` で変更可)。

```toml
api_key = "hieda_live_..."
retain = false     # 毎回 --no-retain を付けたのと同じ
# jobs = 2
# cache = false
```

キーを書いた設定ファイルは、本人だけが読める権限(`chmod 600`)にしてください。ほかの利用者も読める権限だと、CLI はキーを使わずに終了コード 3 で止まります。

| 環境変数 | 用途 |
|---|---|
| `HIEDA_API_KEY` | API キー(設定ファイルより優先) |
| `HIEDA_BASE_URL` | 接続先 |
| `HIEDA_RETAIN` | `false` でサーバーに画像を保持させない |
| `HIEDA_CONFIG` | 設定ファイルの場所 |
| `HIEDA_CACHE_DIR` | キャッシュの場所 |

### 画像の保持

既定では、送った画像と結果を精度の改善のためにサーバーが保持します。保持させないときは `--no-retain` を付けるか、設定で `retain = false` にします。設定で保持しないようにしてある場合に、その回だけ保持させるなら `--retain` を付けます。

### 終了コード

| コード | 意味 |
|---|---|
| 0 | 成功(文字が 1 行も無い画像も成功) |
| 2 | 引数か画像の誤り(400・413・415、対応しない形式、縮めても 4 MB に収まらない、ファイルが無い) |
| 3 | キーの誤り(401・403、キーが無い、設定ファイルの権限) |
| 4 | クレジット不足か上限(402・429 `quota_exceeded`・503 `beta_*`) |
| 5 | 推論の失敗、タイムアウト、通信の誤り |

何枚も読んだときは、失敗のうち最も大きいコードを返します。3 か 4 が出たら、残りのファイルは送りません。誤りのときは `x-request-id` を表示するので、問い合わせのときに添えてください。

## MCP サーバー

`hieda mcp` は stdio で動く MCP サーバーで、ツール `ocr_image`・`ocr_files`・`usage` を持ちます。キー、キャッシュ、保持の設定は CLI と共通です。

```sh
claude mcp add --scope project hieda -- hieda mcp
```

CLI を使う [Agent Skill](skills/hieda/SKILL.md) も同梱しています。

## ライブラリと SDK

| パッケージ | 場所 | 内容 |
|---|---|---|
| Rust | [`crates/hieda`](crates/hieda) | CLI の機能一式(クライアント、送る前の処理、キャッシュ、まとめ読み、出力の形式)。例: [`examples/read.rs`](crates/hieda/examples/read.rs) |
| Python | [`packages/python`](packages/python) | `/v1/ocr` と `/v1/usage` の薄いクライアント。標準ライブラリだけで動く |
| TypeScript | [`packages/typescript`](packages/typescript) | `fetch` だけを使う薄いクライアント。Node 18 以上とブラウザ |

API の仕様は [OpenAPI](https://hieda.belayworks.dev/openapi.yaml) にあります。

## コントリビュート

[CONTRIBUTING.md](CONTRIBUTING.md) を見てください。脆弱性は [SECURITY.md](SECURITY.md) の手順で非公開で報告してください。

## ライセンス

Apache License 2.0。[LICENSE](LICENSE) を参照してください。
