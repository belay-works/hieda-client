# yasumaro (Python)

A thin client for the [Yasumaro](https://yasumaro.belayworks.dev) Japanese OCR API. Standard library only.

## Install

```sh
pip install "git+https://github.com/belay-works/yasumaro-client#subdirectory=packages/python"
```

## Usage

```python
from yasumaro import Client, YasumaroError

c = Client()  # reads YASUMARO_API_KEY and YASUMARO_BASE_URL
r = c.ocr("page.jpg", format="lines", retain=False)
for line in r["lines"]:
    print(line["confidence"], line["text"])
print(c.usage())
```

Rate-limited and 5xx responses are retried with the same rules as the CLI. Images must already be PNG, JPEG or WebP under 4 MB; for metadata removal, shrinking, caching and batch reading, use the [`yasumaro` CLI](../../README.en.md).

## Development

```sh
uv run --directory packages/python python -m unittest discover -s tests -v
```
