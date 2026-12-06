# hieda-client

Command-line tool, Rust library and SDKs for [Hieda](https://hieda.belayworks.dev), an OCR API for Japanese handwriting, receipts, printed documents and vertical text.

[![CI](https://github.com/belay-works/hieda-client/actions/workflows/ci.yml/badge.svg)](https://github.com/belay-works/hieda-client/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/belay-works/hieda-client)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange?logo=rust)](Cargo.toml)
[![API docs](https://img.shields.io/badge/API-OpenAPI-6BA539?logo=openapiinitiative&logoColor=white)](https://hieda.belayworks.dev/openapi.yaml)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/belayworks)

[日本語](README.md)

- **One binary.** `hieda` reads files, folders and globs, and also runs as an MCP server.
- **Safe to send.** Strips GPS and other metadata, applies EXIF orientation, masks regions you choose and shrinks images to fit the 4 MB limit without crushing small text.
- **Never pay twice.** Responses are cached locally by image hash, and interrupted batches resume where they stopped.
- **Useful output.** Plain text, per-line confidence, JSON, Markdown with HTML tables, hOCR, ALTO and CSV.

## Install

```sh
cargo install --git https://github.com/belay-works/hieda-client hieda-cli --locked
```

Requires Rust 1.85 or later. Prebuilt binaries for Linux, macOS and Windows are attached to [Releases](https://github.com/belay-works/hieda-client/releases) for tagged versions.

## Quick start

Create an API key (`hieda_live_...`) in the Hieda dashboard (keys issued earlier as `jpo_live_...` keep working), then:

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

## Usage

```sh
hieda ocr memo.jpg                          # text only
hieda ocr invoice.jpg --format md           # blocks in reading order, tables as HTML
hieda ocr scans/ --format json --out out/   # one file per image: out/<name>.json
hieda ocr 'scans/*.jpg' --format csv > lines.csv
hieda ocr id.jpg --mask 100,200,600,260 --no-retain
hieda prepare id.jpg -o check.jpg --mask 100,200,600,260   # write the image that would be sent, no API call
```

Run `hieda --help` and `hieda <command> --help` for every option.

| `--format` | Output |
|---|---|
| `text` (default) | Line text joined with newlines |
| `lines` | `confidence<TAB>h\|v<TAB>text` (`v` = vertical line) |
| `json` | The API response, with positions mapped back to the original pixels |
| `md` | Markdown in reading order; tables as sanitized HTML (`--layout` is implied) |
| `hocr` | hOCR, one `ocr_line` per line |
| `alto` | ALTO 4, one `TextLine` per line |
| `csv` | `file,index,text,confidence,vertical,x0,y0,x1,y1` |

When reading many files, `-j` sets how many requests run at once (default 2). The server accepts at most 2 concurrent requests per account, so a higher value does not make it faster (extra requests get 429 `too_many_concurrent` and are retried after Retry-After). With `--out`, progress is recorded in `<out>/.hieda-state.jsonl`, so running the same command again skips finished files.

### Configuration

The API key can come from the environment or a TOML config file. `hieda config` prints the path (on Linux `~/.config/hieda/config.toml`; override with `HIEDA_CONFIG`).

```toml
api_key = "hieda_live_..."
retain = false     # same as --no-retain on every call
# jobs = 2
# cache = false
```

A config file that contains a key must be readable only by you (`chmod 600`). Otherwise the CLI refuses to use it and exits with code 3.

| Variable | Purpose |
|---|---|
| `HIEDA_API_KEY` | API key (overrides the file) |
| `HIEDA_BASE_URL` | API endpoint |
| `HIEDA_RETAIN` | `false` to stop the server from retaining images |
| `HIEDA_CONFIG` | Config file path |
| `HIEDA_CACHE_DIR` | Cache directory |

### Data retention

By default the service keeps submitted images and results to improve accuracy. Pass `--no-retain` (or set `retain = false`) to opt out; `--retain` turns it back on for a single run.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Success (including images with no text) |
| 2 | Bad arguments or image (400, 413, 415, unsupported format, still over 4 MB after shrinking, missing file) |
| 3 | Key problem (401, 403, no key, config file permissions) |
| 4 | Out of credits or over a limit (402, 429 `quota_exceeded`, 503 `beta_*`) |
| 5 | Inference failure, timeout or network error |

For batches, the highest code among the failures is returned. Codes 3 and 4 stop the remaining files. Errors print the `x-request-id` to include in support requests.

## MCP server

`hieda mcp` is an MCP server over stdio with the tools `ocr_image`, `ocr_files` and `usage`. It uses the same key, cache and retention settings as the CLI.

```sh
claude mcp add --scope project hieda -- hieda mcp
```

An [Agent Skill](skills/hieda/SKILL.md) that drives the CLI is also included.

## Library and SDKs

| Package | Path | Notes |
|---|---|---|
| Rust | [`crates/hieda`](crates/hieda) | Everything the CLI does: client, image preparation, cache, batch reading, output formats. Example: [`examples/read.rs`](crates/hieda/examples/read.rs) |
| Python | [`packages/python`](packages/python) | Thin client for `/v1/ocr` and `/v1/usage`, standard library only |
| TypeScript | [`packages/typescript`](packages/typescript) | Thin client using `fetch`, for Node 18+ and browsers |

The API itself is described in the [OpenAPI spec](https://hieda.belayworks.dev/openapi.yaml).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

Apache License 2.0. See [LICENSE](LICENSE).
