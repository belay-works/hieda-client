//! 誤りと、終わりの番号への対応。
//!
//! 終わりの番号(スクリプトや AI のエージェントが分けやすいように):
//! 0 = 成功 / 2 = 使い方・画像の誤り(400・413・415)/ 3 = キーの誤り(401・403)/
//! 4 = 払えない・上限(402・429 quota_exceeded・503 beta_*)/ 5 = 推論の失敗・時間切れ・通信(502・504・その他)

use std::fmt;

/// API が返した誤り(または通信の誤り。そのときは `status` が 0)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    /// `error.code`(例 `rate_limited`)。通信の誤りは `network`
    pub code: String,
    pub message: String,
    /// `x-request-id`(問い合わせのときに伝える)
    pub request_id: Option<String>,
    /// `Retry-After`(秒)
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn network(message: impl Into<String>) -> Self {
        ApiError {
            status: 0,
            code: "network".into(),
            message: message.into(),
            request_id: None,
            retry_after: None,
        }
    }

    /// 終わりの番号
    pub fn exit_code(&self) -> i32 {
        match self.status {
            400 | 413 | 415 => 2,
            401 | 403 => 3,
            402 => 4,
            429 if self.code == "quota_exceeded" => 4,
            503 if self.code.starts_with("beta_") => 4,
            _ => 5,
        }
    }

    /// ほかのファイルでも同じ結果になる誤りか(まとめて読むときは残りを止める)
    pub fn stops_batch(&self) -> bool {
        matches!(self.exit_code(), 3 | 4)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status == 0 {
            write!(f, "通信の誤り: {}", self.message)?;
        } else {
            write!(f, "{} {}: {}", self.status, self.code, self.message)?;
        }
        if let Some(r) = &self.request_id {
            write!(f, "(x-request-id: {r})")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

/// このクレートの誤り
#[derive(Debug)]
pub enum Error {
    Api(ApiError),
    /// 画像の誤り(形式・壊れている・縮めても 4 MB に収まらない)。終わりの番号 2
    Image(String),
    /// 設定の誤り(キーが無い・設定ファイルの権限)。終わりの番号 3
    Config(String),
    /// 使い方の誤り。終わりの番号 2
    Usage(String),
    Io(std::io::Error),
}

impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Api(e) => e.exit_code(),
            Error::Image(_) | Error::Usage(_) => 2,
            Error::Config(_) => 3,
            Error::Io(_) => 2,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Api(e) => e.fmt(f),
            Error::Image(m) | Error::Config(m) | Error::Usage(m) => f.write_str(m),
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Error::Api(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(status: u16, code: &str) -> ApiError {
        ApiError {
            status,
            code: code.into(),
            message: String::new(),
            request_id: None,
            retry_after: None,
        }
    }

    #[test]
    fn exit_codes_follow_status() {
        assert_eq!(e(400, "invalid_parameter").exit_code(), 2);
        assert_eq!(e(413, "too_large").exit_code(), 2);
        assert_eq!(e(415, "unsupported_image").exit_code(), 2);
        assert_eq!(e(401, "missing_key").exit_code(), 3);
        assert_eq!(e(403, "invalid_key").exit_code(), 3);
        assert_eq!(e(402, "payment_required").exit_code(), 4);
        assert_eq!(e(429, "quota_exceeded").exit_code(), 4);
        assert_eq!(e(429, "rate_limited").exit_code(), 5);
        assert_eq!(e(503, "beta_budget_exhausted").exit_code(), 4);
        assert_eq!(e(502, "inference_failed").exit_code(), 5);
        assert_eq!(e(504, "inference_timeout").exit_code(), 5);
        assert_eq!(ApiError::network("x").exit_code(), 5);
    }
}
