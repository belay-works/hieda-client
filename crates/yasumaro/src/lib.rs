//! Yasumaro(日本語 OCR の API)のクライアント。
//!
//! - [`client`] — API を呼ぶ(`/v1/ocr`・`/v1/usage`)。429 の Retry-After と 5xx の送り直しもここ
//! - [`prepare`] — 送る前の下ごしらえ(4 MB に収める・メタデータを消す・矩形を塗る)
//! - [`cache`] — 同じ画像に二度払わないための手元のキャッシュ
//! - [`batch`] — ファイル・フォルダ・glob をまとめて読む(同時の数・続きから)
//! - [`output`] — text / lines / json / md / hOCR / ALTO / CSV
//! - [`config`] — 環境変数と設定ファイル
//!
//! API の仕様: <https://yasumaro.belayworks.dev/openapi.yaml>。
//! 非同期(`/v1/jobs`)やバッチ(`/v1/batches`)が増えたら、[`client::Client`] にメソッドを足す
//! (要求と送り直しは [`client::Client::send`] にまとめてある)。

pub mod batch;
pub mod cache;
pub mod client;
pub mod config;
pub mod error;
pub mod output;
pub mod prepare;

pub use client::{Client, OcrOptions, OcrOutcome};
pub use error::{ApiError, Error};

/// 既定の接続先
pub const DEFAULT_BASE_URL: &str = "https://yasumaro.belayworks.dev";
/// API が受け付ける画像の上限(4 MB)
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
