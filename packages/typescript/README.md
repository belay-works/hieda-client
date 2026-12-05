# yasumaro (TypeScript)

A thin client for the [Yasumaro](https://yasumaro.belayworks.dev) Japanese OCR API. Uses only `fetch`, so it runs on Node 18+ and in browsers.

## Usage

```ts
import { Client, YasumaroError } from "yasumaro";

const c = new Client({ apiKey: process.env.YASUMARO_API_KEY! });
const r = await c.ocr(await (await fetch("https://example.com/page.jpg")).blob(), "lines", { retain: false });
for (const l of r.lines) console.log(l.confidence, l.text);
console.log(await c.usage());
```

To call the API directly from a browser, add your site to the key's allowed origins in the Yasumaro dashboard. The key is visible to anyone using the page.

Images must already be PNG, JPEG or WebP under 4 MB; for metadata removal, shrinking, caching and batch reading, use the [`yasumaro` CLI](../../README.en.md).

## Development

```sh
npm ci
npm run typecheck
npm test   # Node 22.6+
```
