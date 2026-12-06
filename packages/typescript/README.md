# hieda (TypeScript)

A thin client for the [Hieda](https://hieda.belayworks.dev) Japanese OCR API. Uses only `fetch`, so it runs on Node 18+ and in browsers.

## Usage

```ts
import { Client, HiedaError } from "hieda";

const c = new Client({ apiKey: process.env.HIEDA_API_KEY! });
const r = await c.ocr(await (await fetch("https://example.com/page.jpg")).blob(), "lines", { retain: false });
for (const l of r.lines) console.log(l.confidence, l.text);
console.log(r.retained); // true / false from x-hieda-retained, null if the server did not say
console.log(await c.usage());
```

To call the API directly from a browser, add your site to the key's allowed origins in the Hieda dashboard. The key is visible to anyone using the page.

429 `rate_limited` and `too_many_concurrent` (the server accepts 2 concurrent requests per account) and 5xx responses are retried with the same rules as the CLI. Images must already be PNG, JPEG or WebP under 4 MB; for metadata removal, shrinking, caching and batch reading, use the [`hieda` CLI](../../README.en.md).

## Development

```sh
npm ci
npm run typecheck
npm test   # Node 22.6+
```
