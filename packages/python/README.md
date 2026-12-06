# hieda (Python)

A thin client for the [Hieda](https://hieda.belayworks.dev) Japanese OCR API. Standard library only.

## Install

```sh
pip install "git+https://github.com/belay-works/hieda-client#subdirectory=packages/python"
```

## Usage

```python
from hieda import Client, HiedaError

c = Client()  # reads HIEDA_API_KEY and HIEDA_BASE_URL
r = c.ocr("page.jpg", format="lines", retain=False)
for line in r["lines"]:
    print(line["confidence"], line["text"])
print(r["retained"])  # True / False from x-hieda-retained, None if the server did not say
print(c.usage())
```

429 `rate_limited` and `too_many_concurrent` (the server accepts 2 concurrent requests per account) and 5xx responses are retried with the same rules as the CLI. Images must already be PNG, JPEG or WebP under 4 MB; for metadata removal, shrinking, caching and batch reading, use the [`hieda` CLI](../../README.en.md).

## Development

```sh
uv run --directory packages/python python -m unittest discover -s tests -v
```
