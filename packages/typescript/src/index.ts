/**
 * Hieda(日本語 OCR の API)の薄いクライアント。fetch だけを使う(Node 18 以上・ブラウザ)。
 *
 * 送り直し: 429 rate_limited(1 分あたりの回数)と too_many_concurrent(アカウントごとの同時の数。サーバーは同時 2 件まで)は
 * Retry-After の秒数(+1。無ければ 5 秒)だけ待って、合わせて maxRetries 回まで。502・504 などの 5xx は 2・4 秒待って 2 回まで
 * (推論の失敗・時間切れは課金されない)。通信の誤りは送り直さない(サーバーが読み終えて課金していることがあるため)。
 * ブラウザから直接呼ぶときは、管理画面でキーに「許可する Origin」を設定する。キーは利用者の手元に置かれる前提で扱う。
 */

export const DEFAULT_BASE_URL = "https://hieda.belayworks.dev";
export const MAX_IMAGE_BYTES = 4 * 1024 * 1024;
/** Retry-After を待って送り直す 429。rate_limited はキーの 1 分あたりの回数、too_many_concurrent はアカウントの同時の数 */
const WAIT_AND_RETRY: readonly string[] = ["rate_limited", "too_many_concurrent"];

export type Line = { text: string; bbox: [number, number, number, number]; confidence: number; vertical: boolean };
export type Block = {
  type: string; bbox: [number, number, number, number]; order: number; text: string; lines: number[];
  conf?: number | null; html?: string; unassigned?: boolean;
};
export type Charge = { credits: number; free: number; prepaid: number; metered: number };
/**
 * retained: サーバーがこの画像と結果を保持したか。応答のヘッダー x-hieda-retained(無ければ旧名 x-jpo-retained)が
 * "true" なら true、ほかの値なら false、ヘッダーが無ければ null
 */
export type TextResult = { text: string; min_confidence: number | null; blocks?: Block[]; model: string; usage: Charge; retained: boolean | null };
export type LinesResult = { lines: Line[]; width: number; height: number; blocks?: Block[]; model: string; usage: Charge; retained: boolean | null };
export type Usage = { free_remaining: number; prepaid_remaining: number; metered_this_month: number };

export type OcrOptions = {
  /** 図・表・本文のブロックも求める(1 ページ 4 秒ほど遅くなる) */
  layout?: boolean;
  /** false で X-Hieda-Retain: false(この画像と結果を保持させない)。省略するとキー・管理画面の設定 */
  retain?: boolean;
  /** 省略すると中身から見分ける(PNG・JPEG・WebP) */
  contentType?: string;
  signal?: AbortSignal;
};

export type ClientOptions = {
  apiKey: string;
  baseUrl?: string;
  /** 1 回の要求の上限(ミリ秒。既定 100 秒。推論は 80 秒で 504 になる) */
  timeoutMs?: number;
  maxRetries?: number;
  maxServerRetries?: number;
  fetch?: typeof fetch;
  /** 待つ関数(試験用) */
  sleep?: (ms: number) => Promise<void>;
};

export class HiedaError extends Error {
  readonly status: number;
  readonly code: string;
  readonly requestId?: string;
  readonly retryAfter?: number;

  constructor(status: number, code: string, message: string, requestId?: string, retryAfter?: number) {
    super(`${status} ${code}: ${message}${requestId ? ` (x-request-id: ${requestId})` : ""}`);
    this.name = "HiedaError";
    this.status = status;
    this.code = code;
    this.requestId = requestId;
    this.retryAfter = retryAfter;
  }

  /** CLI と同じ終わりの番号(2 = 画像・引数 / 3 = キー / 4 = 払えない・上限 / 5 = 推論・通信) */
  get exitCode(): number {
    if ([400, 413, 415].includes(this.status)) return 2;
    if (this.status === 401 || this.status === 403) return 3;
    if (this.status === 402 || (this.status === 429 && this.code === "quota_exceeded") || (this.status === 503 && this.code.startsWith("beta_"))) return 4;
    return 5;
  }
}

type ImageInput = Blob | ArrayBuffer | Uint8Array;

function sniff(b: Uint8Array): string | undefined {
  if (b.length >= 8 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) return "image/png";
  if (b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return "image/jpeg";
  const ascii = (i: number, j: number) => String.fromCharCode(...b.subarray(i, j));
  if (b.length >= 12 && ascii(0, 4) === "RIFF" && ascii(8, 12) === "WEBP") return "image/webp";
  return undefined;
}

export class Client {
  readonly baseUrl: string;
  #apiKey: string;
  #timeoutMs: number;
  #maxRetries: number;
  #maxServerRetries: number;
  #fetch: typeof fetch;
  #sleep: (ms: number) => Promise<void>;

  constructor(o: ClientOptions) {
    if (!o.apiKey) throw new HiedaError(401, "missing_key", "apiKey が要る");
    this.#apiKey = o.apiKey;
    this.baseUrl = (o.baseUrl ?? DEFAULT_BASE_URL).replace(/\/+$/, "");
    this.#timeoutMs = o.timeoutMs ?? 100_000;
    this.#maxRetries = o.maxRetries ?? 5;
    this.#maxServerRetries = o.maxServerRetries ?? 2;
    this.#fetch = o.fetch ?? globalThis.fetch.bind(globalThis);
    this.#sleep = o.sleep ?? ((ms) => new Promise((r) => setTimeout(r, ms)));
  }

  /** 画像 1 枚を読む(format は "text" か "lines") */
  async ocr(image: ImageInput, format: "lines", options?: OcrOptions): Promise<LinesResult>;
  async ocr(image: ImageInput, format?: "text", options?: OcrOptions): Promise<TextResult>;
  async ocr(image: ImageInput, format: "text" | "lines" = "text", options: OcrOptions = {}): Promise<TextResult | LinesResult> {
    const bytes = image instanceof Blob ? new Uint8Array(await image.arrayBuffer()) : image instanceof Uint8Array ? image : new Uint8Array(image);
    const type = options.contentType ?? (image instanceof Blob && image.type ? image.type : sniff(bytes));
    if (!type) throw new HiedaError(415, "unsupported_image", "PNG・JPEG・WebP だけを読める");
    if (bytes.byteLength > MAX_IMAGE_BYTES) throw new HiedaError(413, "too_large", "API は 4 MB まで(先に縮める)");
    const headers: Record<string, string> = { "Content-Type": type };
    if (options.retain !== undefined) headers["X-Hieda-Retain"] = options.retain ? "true" : "false";
    const q = `?format=${format}${options.layout ? "&layout=true" : ""}`;
    const [body, h] = await this.#send<TextResult | LinesResult>("POST", `/v1/ocr${q}`, headers, bytes, options.signal);
    const flag = h.get("x-hieda-retained") ?? h.get("x-jpo-retained");
    return { ...body, retained: flag === null ? null : flag.trim() === "true" };
  }

  /** クレジットの残り */
  async usage(signal?: AbortSignal): Promise<Usage> {
    return (await this.#send<Usage>("GET", "/v1/usage", {}, undefined, signal))[0];
  }

  async #send<T>(method: string, path: string, headers: Record<string, string>, body: Uint8Array | undefined, signal?: AbortSignal): Promise<[T, Headers]> {
    let rateTries = 0, serverTries = 0;
    for (;;) {
      const timeout = AbortSignal.timeout(this.#timeoutMs);
      let res: Response;
      try {
        res = await this.#fetch(this.baseUrl + path, {
          method,
          headers: { Authorization: `Bearer ${this.#apiKey}`, ...headers },
          body: body as BodyInit | undefined,
          signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
        });
      } catch (e) {
        throw new HiedaError(0, "network", e instanceof Error ? e.message : String(e));
      }
      const requestId = res.headers.get("x-request-id") ?? undefined;
      const text = await res.text();
      let json: any = null;
      try { json = text ? JSON.parse(text) : null; } catch { /* 本文が JSON でない */ }
      if (res.ok) {
        if (json === null) throw new HiedaError(res.status, "network", "応答が JSON でない", requestId);
        return [json as T, res.headers];
      }
      const ra = res.headers.get("retry-after");
      const retryAfter = ra && /^\d+$/.test(ra.trim()) ? Number(ra) : undefined;
      const code = json?.error?.code ?? json?.message ?? "error";
      const err = new HiedaError(res.status, code, json?.error?.message ?? json?.message ?? "", requestId, retryAfter);
      if (res.status === 429 && WAIT_AND_RETRY.includes(code) && rateTries < this.#maxRetries) {
        const wait = (retryAfter ?? 4) + 1;
        if (wait <= 120) { rateTries++; await this.#sleep(wait * 1000); continue; }
      }
      if (res.status >= 500 && !String(code).startsWith("beta_") && serverTries < this.#maxServerRetries) {
        await this.#sleep(2000 * 2 ** serverTries);
        serverTries++;
        continue;
      }
      throw err;
    }
  }
}
