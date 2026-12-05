# Contributing

Bug reports and pull requests are welcome. For larger changes, please open an issue first.

## Checks

Run these before opening a pull request:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
uv run --directory packages/python python -m unittest discover -s tests -v
(cd packages/typescript && npm ci && npm run typecheck && npm test)
```

The TypeScript tests need Node 22.6 or later.

## Third-party licenses

`THIRD_PARTY_LICENSES` is shipped in the release archives. Regenerate it whenever Rust dependencies change:

```sh
cargo install cargo-about --locked --features cli
cargo about generate --locked -o THIRD_PARTY_LICENSES about.hbs
```

## Security issues

Do not open public issues for vulnerabilities. See [SECURITY.md](SECURITY.md).
