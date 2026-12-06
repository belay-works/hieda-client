//! API を呼ぶ。
//!
//! 送り直しの規則([`retry_delay`]):
//! - 429 `rate_limited`(キーの 1 分あたりの回数)と `too_many_concurrent`(アカウントの同時の数。サーバーは
//!   同時 2 件まで・Retry-After 5 秒): `Retry-After` の秒数 +1 だけ待つ(無ければ 5 秒)。合わせて `max_rate_limit_retries` 回まで
//! - 5xx(502 `inference_failed`・504 `inference_timeout` など。課金されない)と、つなげなかった誤り
//!   (`connect`。名前が引けない・接続を断られた): 2・4 秒…と待って `max_server_retries` 回まで
//! - 送ったあとの通信の誤り(読み取りの時間切れ・切断。`network`)は送り直さない。サーバーが読み終えて
//!   課金していることがあり、送り直すと二度払うため
//! - 送り直さないもの: 429 `quota_exceeded`(キーの日・月の上限)、503 `beta_*`(ベータの予算・1 日の枠。
//!   `Retry-After` が翌日までの秒数なので待たない)、4xx
//!
//! `/v1/jobs`・`/v1/batches` を足すときは、[`Client::send`] を使うメソッドを足す。

use std::io::Read;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::error::ApiError;

/// 送り直しの決まり
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_rate_limit_retries: u32,
    pub max_server_retries: u32,
    /// 5xx の最初の待ち(2 回目は 2 倍)
    pub server_backoff: Duration,
    /// Retry-After がこれより長ければ待たずに誤りにする
    pub max_wait: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_rate_limit_retries: 5,
            max_server_retries: 2,
            server_backoff: Duration::from_secs(2),
            max_wait: Duration::from_secs(120),
        }
    }
}

/// `attempt` 回目(0 から)の失敗のあと、どれだけ待って送り直すか。送り直さないなら `None`
pub fn retry_delay(err: &ApiError, attempt: u32, policy: &RetryPolicy) -> Option<Duration> {
    match err.status {
        429 if err.code == "rate_limited" || err.code == "too_many_concurrent" => {
            if attempt >= policy.max_rate_limit_retries {
                return None;
            }
            // rate_limited は次の分が始まるまでの秒数、too_many_concurrent は空くまでの目安。境目でずれないよう 1 秒足す
            let wait = Duration::from_secs(err.retry_after.unwrap_or(4) + 1);
            (wait <= policy.max_wait).then_some(wait)
        }
        503 if err.code.starts_with("beta_") => None,
        0 if err.code != "connect" => None,
        0 | 500..=599 => {
            if attempt >= policy.max_server_retries {
                return None;
            }
            Some(policy.server_backoff * 2u32.pow(attempt))
        }
        _ => None,
    }
}

/// 1 回の OCR の指定
#[derive(Debug, Clone, Default)]
pub struct OcrOptions {
    /// 図・表・本文のブロックも求める(1 ページ 4 秒ほど遅くなる)
    pub layout: bool,
    /// `X-Hieda-Retain`。`None` ならキーか管理画面の設定に従う
    pub retain: Option<bool>,
}

/// クレジットの残り(`/v1/usage`)
#[derive(Debug, Clone, Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct Usage {
    pub free_remaining: i64,
    pub prepaid_remaining: i64,
    pub metered_this_month: i64,
}

/// `/v1/ocr?format=lines` の応答と、その付帯の情報
#[derive(Debug, Clone)]
pub struct OcrOutcome {
    /// 応答の JSON そのもの(知らない欄も落とさない)
    pub body: Value,
    pub request_id: Option<String>,
    /// `x-hieda-retained`(サーバーが古い `x-jpo-retained` しか返さないときはそちら)
    pub retained: Option<bool>,
}

impl OcrOutcome {
    /// この要求で使ったクレジット
    pub fn credits(&self) -> Option<i64> {
        self.body.get("usage")?.get("credits")?.as_i64()
    }
}

/// API のクライアント
#[derive(Clone)]
pub struct Client {
    base_url: String,
    api_key: String,
    agent: ureq::Agent,
    pub retry: RetryPolicy,
    sleeper: fn(Duration),
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // キーは出さない
        f.debug_struct("Client")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// 応答そのもの(状態・ヘッダー・本文)。`send` が返す
#[derive(Debug, Clone)]
pub struct RawResponse {
    pub status: u16,
    pub request_id: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl RawResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl Client {
    pub fn new(base_url: &str, api_key: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            // 推論は 80 秒で打ち切られる(504)。API は呼ぶ側の timeout を 90 秒以上にと言っている
            .timeout(Duration::from_secs(100))
            .user_agent(concat!("hieda-rs/", env!("CARGO_PKG_VERSION")))
            .build();
        Client {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            agent,
            retry: RetryPolicy::default(),
            sleeper: std::thread::sleep,
        }
    }

    /// 待つ関数を差し替える(試験用)
    pub fn with_sleeper(mut self, f: fn(Duration)) -> Self {
        self.sleeper = f;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 画像 1 枚を読む。応答は常に `format=lines`(text は行をつないで作れる。hOCR・ALTO・CSV には位置が要る)
    pub fn ocr(
        &self,
        image: &[u8],
        content_type: &str,
        opts: &OcrOptions,
    ) -> Result<OcrOutcome, ApiError> {
        let path = if opts.layout {
            "/v1/ocr?format=lines&layout=true"
        } else {
            "/v1/ocr?format=lines"
        };
        let mut headers = vec![("Content-Type", content_type.to_string())];
        if let Some(r) = opts.retain {
            headers.push((
                "X-Hieda-Retain",
                if r { "true" } else { "false" }.to_string(),
            ));
        }
        let r = self.send("POST", path, &headers, Some(image))?;
        let retained = r
            .header("x-hieda-retained")
            .or_else(|| r.header("x-jpo-retained"))
            .map(|v| v == "true");
        Ok(OcrOutcome {
            body: r.body,
            request_id: r.request_id,
            retained,
        })
    }

    /// クレジットの残り
    pub fn usage(&self) -> Result<Usage, ApiError> {
        let r = self.send("GET", "/v1/usage", &[], None)?;
        serde_json::from_value(r.body)
            .map_err(|e| ApiError::network(format!("応答を読めない: {e}")))
    }

    /// 要求を送る(送り直しの規則つき)。2xx 以外は [`ApiError`]
    pub fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<RawResponse, ApiError> {
        let mut attempt = 0;
        loop {
            match self.send_once(method, path, headers, body) {
                Ok(r) => return Ok(r),
                Err(e) => match retry_delay(&e, attempt, &self.retry) {
                    Some(d) => {
                        (self.sleeper)(d);
                        attempt += 1;
                    }
                    None => return Err(e),
                },
            }
        }
    }

    fn send_once(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<RawResponse, ApiError> {
        let mut req = self
            .agent
            .request(method, &format!("{}{}", self.base_url, path));
        req = req.set("Authorization", &format!("Bearer {}", self.api_key));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        let res = match body {
            Some(b) => req.send_bytes(b),
            None => req.call(),
        };
        match res {
            Ok(r) => {
                let (status, rid, hs) = meta(&r);
                let body = read_json(r).map_err(|m| ApiError {
                    request_id: rid.clone(),
                    ..ApiError::network(m)
                })?;
                Ok(RawResponse {
                    status,
                    request_id: rid,
                    headers: hs,
                    body,
                })
            }
            Err(ureq::Error::Status(status, r)) => {
                let (_, rid, _) = meta(&r);
                let retry_after = r
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let j = read_json(r).unwrap_or(Value::Null);
                let err = j.get("error");
                let code = err
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .or_else(|| j.get("message").and_then(Value::as_str))
                    .unwrap_or("error")
                    .to_string();
                let message = err
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| j.get("message").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                Err(ApiError {
                    status,
                    code,
                    message,
                    request_id: rid,
                    retry_after,
                })
            }
            Err(ureq::Error::Transport(t)) => {
                let connect = matches!(
                    t.kind(),
                    ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed
                );
                let mut e = ApiError::network(t.to_string());
                if connect {
                    e.code = "connect".into();
                }
                Err(e)
            }
        }
    }
}

fn meta(r: &ureq::Response) -> (u16, Option<String>, Vec<(String, String)>) {
    let hs = r
        .headers_names()
        .into_iter()
        .filter_map(|k| r.header(&k).map(|v| (k.clone(), v.to_string())))
        .collect();
    (r.status(), r.header("x-request-id").map(str::to_string), hs)
}

fn read_json(r: ureq::Response) -> Result<Value, String> {
    let mut s = String::new();
    // 応答は大きくても数 MB(表の HTML を含む)。16 MB で打ち切る
    r.into_reader()
        .take(16 * 1024 * 1024)
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&s).map_err(|e| format!("応答が JSON でない: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(status: u16, code: &str, ra: Option<u64>) -> ApiError {
        ApiError {
            status,
            code: code.into(),
            message: String::new(),
            request_id: None,
            retry_after: ra,
        }
    }

    #[test]
    fn rate_limited_waits_retry_after_plus_one() {
        let p = RetryPolicy::default();
        assert_eq!(
            retry_delay(&err(429, "rate_limited", Some(7)), 0, &p),
            Some(Duration::from_secs(8))
        );
        assert_eq!(
            retry_delay(&err(429, "rate_limited", None), 0, &p),
            Some(Duration::from_secs(5))
        );
    }

    #[test]
    fn too_many_concurrent_waits_like_rate_limited() {
        let p = RetryPolicy::default();
        assert_eq!(
            retry_delay(&err(429, "too_many_concurrent", Some(5)), 0, &p),
            Some(Duration::from_secs(6))
        );
        assert_eq!(
            retry_delay(&err(429, "too_many_concurrent", None), 0, &p),
            Some(Duration::from_secs(5))
        );
        assert!(
            retry_delay(
                &err(429, "too_many_concurrent", Some(5)),
                p.max_rate_limit_retries,
                &p
            )
            .is_none()
        );
    }

    #[test]
    fn rate_limited_gives_up_after_max() {
        let p = RetryPolicy::default();
        assert!(
            retry_delay(
                &err(429, "rate_limited", Some(1)),
                p.max_rate_limit_retries,
                &p
            )
            .is_none()
        );
    }

    #[test]
    fn too_long_retry_after_is_not_waited() {
        let p = RetryPolicy::default();
        assert!(retry_delay(&err(429, "rate_limited", Some(3600)), 0, &p).is_none());
    }

    #[test]
    fn quota_and_beta_are_not_retried() {
        let p = RetryPolicy::default();
        assert!(retry_delay(&err(429, "quota_exceeded", None), 0, &p).is_none());
        assert!(retry_delay(&err(503, "beta_daily_capacity", Some(3000)), 0, &p).is_none());
        assert!(retry_delay(&err(400, "invalid_parameter", None), 0, &p).is_none());
        assert!(retry_delay(&err(403, "invalid_key", None), 0, &p).is_none());
    }

    #[test]
    fn server_errors_back_off_a_few_times() {
        let p = RetryPolicy::default();
        assert_eq!(
            retry_delay(&err(502, "inference_failed", None), 0, &p),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            retry_delay(&err(504, "inference_timeout", None), 1, &p),
            Some(Duration::from_secs(4))
        );
        assert!(retry_delay(&err(504, "inference_timeout", None), 2, &p).is_none());
        assert_eq!(
            retry_delay(&err(0, "connect", None), 0, &p),
            Some(Duration::from_secs(2))
        );
        // 送ったあとに切れたものは、課金されているかもしれないので送り直さない
        assert!(retry_delay(&ApiError::network("timed out"), 0, &p).is_none());
    }
}
