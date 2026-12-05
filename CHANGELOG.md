# Changelog

All notable changes to this project are documented in this file.
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0]

### Added

- `yasumaro` CLI with the `ocr`, `prepare`, `usage`, `config` and `mcp` commands.
- Output formats: `text`, `lines`, `json`, `md`, `hocr`, `alto` and `csv`.
- Image preparation before upload: metadata removal, EXIF orientation, masking and shrinking to fit 4 MB.
- Local response cache and resumable batch reading.
- MCP server over stdio with the `ocr_image`, `ocr_files` and `usage` tools.
- Rust library `yasumaro`.
- Python and TypeScript SDKs for `/v1/ocr` and `/v1/usage`.
- Agent Skill for the CLI.
- Prebuilt binaries for Linux, macOS and Windows, with `THIRD_PARTY_LICENSES`.

[Unreleased]: https://github.com/belay-works/yasumaro-client/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/belay-works/yasumaro-client/releases/tag/v0.1.0
