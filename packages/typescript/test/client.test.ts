import { test } from "node:test";
import assert from "node:assert/strict";
import { Client, HiedaError } from "../src/index.ts";

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0]);
const LINES = { lines: [{ text: "買い物メモ", bbox: [1, 2, 3, 4], confidence: 0.9, vertical: false }], width: 10, height: 10, model: "m", usage: { credits: 1, free: 1, prepaid: 0, metered: 0 } };

type Seen = { url: string; init: RequestInit };
function mock(replies: Array<[number, unknown, Record<string, string>?]>) {
  const seen: Seen[] = [];
  const f = (async (url: string, init: RequestInit) => {
    seen.push({ url, init });
    const [status, body, headers] = replies.length > 1 ? replies.shift()! : replies[0];
    return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "x-request-id": "req-ts", ...headers } });
  }) as unknown as typeof fetch;
  const slept: number[] = [];
  const client = new Client({ apiKey: "hieda_live_test", baseUrl: "http://mock/", fetch: f, sleep: async (ms) => { slept.push(ms); } });
  return { client, seen, slept };
}

test("ocr sends key, type, retain and layout", async () => {
  const m = mock([[200, LINES]]);
  const r = await m.client.ocr(PNG, "lines", { layout: true, retain: false });
  assert.equal(r.lines[0].text, "買い物メモ");
  assert.equal(m.seen[0].url, "http://mock/v1/ocr?format=lines&layout=true");
  const h = m.seen[0].init.headers as Record<string, string>;
  assert.equal(h.Authorization, "Bearer hieda_live_test");
  assert.equal(h["Content-Type"], "image/png");
  assert.equal(h["X-Hieda-Retain"], "false");
});

test("Blob keeps its type", async () => {
  const m = mock([[200, { text: "a", min_confidence: 1, model: "m", usage: {} }]]);
  await m.client.ocr(new Blob([PNG], { type: "image/webp" }));
  assert.equal((m.seen[0].init.headers as Record<string, string>)["Content-Type"], "image/webp");
  assert.equal(m.seen[0].url, "http://mock/v1/ocr?format=text");
});

test("rate_limited waits Retry-After + 1 seconds", async () => {
  const m = mock([[429, { error: { code: "rate_limited", message: "x" } }, { "retry-after": "3" }], [200, LINES]]);
  await m.client.ocr(PNG, "lines");
  assert.deepEqual(m.slept, [4000]);
  assert.equal(m.seen.length, 2);
});

test("too_many_concurrent waits Retry-After + 1 seconds", async () => {
  // サーバーはアカウントごとに同時 2 件まで。超えると 429 too_many_concurrent と Retry-After: 5
  const m = mock([[429, { error: { code: "too_many_concurrent", message: "x" } }, { "retry-after": "5" }], [200, LINES]]);
  const r = await m.client.ocr(PNG, "lines");
  assert.equal(r.lines[0].text, "買い物メモ");
  assert.deepEqual(m.slept, [6000]);
  assert.equal(m.seen.length, 2);
});

test("retained comes from x-hieda-retained, then x-jpo-retained", async () => {
  const cases: Array<[Record<string, string>, boolean | null]> = [
    [{ "x-hieda-retained": "true" }, true], [{ "x-hieda-retained": "false" }, false], [{ "x-jpo-retained": "true" }, true], [{}, null],
  ];
  for (const [h, want] of cases) {
    const m = mock([[200, LINES, h]]);
    assert.equal((await m.client.ocr(PNG, "lines")).retained, want);
  }
});

test("quota_exceeded is not retried", async () => {
  const m = mock([[429, { error: { code: "quota_exceeded", message: "上限" } }]]);
  await assert.rejects(m.client.ocr(PNG), (e: HiedaError) => e.code === "quota_exceeded" && e.exitCode === 4 && e.requestId === "req-ts");
  assert.equal(m.seen.length, 1);
});

test("5xx is retried twice", async () => {
  const m = mock([[502, { error: { code: "inference_failed", message: "x" } }]]);
  await assert.rejects(m.client.ocr(PNG), (e: HiedaError) => e.exitCode === 5);
  assert.equal(m.seen.length, 3);
  assert.deepEqual(m.slept, [2000, 4000]);
});

test("gateway errors and usage", async () => {
  const bad = mock([[403, { message: "Forbidden", error: { code: "invalid_key", message: "違う" } }]]);
  await assert.rejects(bad.client.usage(), (e: HiedaError) => e.status === 403 && e.code === "invalid_key" && e.exitCode === 3);
  const ok = mock([[200, { free_remaining: 9, prepaid_remaining: 0, metered_this_month: 0 }]]);
  assert.equal((await ok.client.usage()).free_remaining, 9);
  assert.equal(ok.seen[0].init.method, "GET");
});

test("local checks do not call the API", async () => {
  const m = mock([[200, LINES]]);
  await assert.rejects(m.client.ocr(new TextEncoder().encode("GIF89a")), (e: HiedaError) => e.exitCode === 2);
  const big = new Uint8Array(4 * 1024 * 1024 + 1);
  big.set(PNG);
  await assert.rejects(m.client.ocr(big), (e: HiedaError) => e.code === "too_large");
  assert.equal(m.seen.length, 0);
});
