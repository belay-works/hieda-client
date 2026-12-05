//! 設定。環境変数が設定ファイルより勝つ。
//!
//! | 環境変数 | 設定ファイルの欄 | 意味 |
//! |---|---|---|
//! | `YASUMARO_API_KEY` | `api_key` | API キー(`jpo_live_...`) |
//! | `YASUMARO_BASE_URL` | `base_url` | 接続先(既定 `https://yasumaro.belayworks.dev`) |
//! | `YASUMARO_RETAIN` | `retain` | `false` で既定を「保持しない」に(`X-Jpo-Retain: false`) |
//! | `YASUMARO_CONFIG` | — | 設定ファイルの場所 |
//!
//! 設定ファイルは TOML。既定の場所は OS の設定の場所の `yasumaro/config.toml`
//! (Linux は `$XDG_CONFIG_HOME/yasumaro/config.toml`、無ければ `~/.config/yasumaro/config.toml`)。
//! キーを置くなら、ファイルは持ち主だけが読める権限(600)にする。ほかの人が読める権限なら、キーを使わずに誤りにする。

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::DEFAULT_BASE_URL;
use crate::error::Error;

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub retain: Option<bool>,
    /// 同時に送る数(既定は [`crate::batch::DEFAULT_JOBS`])
    pub jobs: Option<usize>,
    /// false でキャッシュを使わない
    pub cache: Option<bool>,
}

/// 実際に使う設定
#[derive(Debug, Clone)]
pub struct Config {
    api_key: Option<String>,
    pub base_url: String,
    pub retain: Option<bool>,
    pub jobs: Option<usize>,
    pub cache: bool,
    /// 読んだ設定ファイル(無ければ None)
    pub file: Option<PathBuf>,
}

impl Config {
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("YASUMARO_CONFIG").filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p));
        }
        dirs::config_dir().map(|d| d.join("yasumaro").join("config.toml"))
    }

    /// 環境変数と既定の設定ファイルから読む
    pub fn load() -> Result<Config, Error> {
        let env = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self::load_from(Self::default_path().as_deref(), env)
    }

    /// 試験しやすいように、環境変数を引く関数を外から渡す
    pub fn load_from(
        path: Option<&Path>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Config, Error> {
        let (file, used) = match path {
            Some(p) if p.exists() => {
                let s = std::fs::read_to_string(p)?;
                let f: FileConfig = toml::from_str(&s).map_err(|e| {
                    Error::Config(format!("{}: 設定ファイルを読めない: {e}", p.display()))
                })?;
                if f.api_key.is_some() {
                    check_private(p)?;
                }
                (f, Some(p.to_path_buf()))
            }
            _ => (FileConfig::default(), None),
        };
        let retain =
            match env("YASUMARO_RETAIN") {
                Some(v) => Some(parse_bool(&v).ok_or_else(|| {
                    Error::Config(format!("YASUMARO_RETAIN は true か false: {v}"))
                })?),
                None => file.retain,
            };
        Ok(Config {
            api_key: env("YASUMARO_API_KEY").or(file.api_key),
            base_url: env("YASUMARO_BASE_URL")
                .or(file.base_url)
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
            retain,
            jobs: file.jobs,
            cache: file.cache.unwrap_or(true),
            file: used,
        })
    }

    /// キー。無ければ誤り(終わりの番号 3)
    pub fn api_key(&self) -> Result<&str, Error> {
        self.api_key.as_deref().ok_or_else(|| {
            Error::Config("API キーが無い。管理画面の「API キー」で発行して、環境変数 YASUMARO_API_KEY か設定ファイルの api_key に置く".into())
        })
    }

    pub fn has_api_key(&self) -> bool {
        self.api_key.is_some()
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(unix)]
fn check_private(p: &Path) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(p)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(Error::Config(format!(
            "{}: API キーを置いた設定ファイルは、ほかの人が読めない権限にする(chmod 600。いまは {:o})",
            p.display(),
            mode & 0o777
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private(_p: &Path) -> Result<(), Error> {
    // Windows は利用者のフォルダの ACL に任せる
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn defaults_without_file() {
        let c = Config::load_from(None, none).unwrap();
        assert_eq!(c.base_url, DEFAULT_BASE_URL);
        assert!(c.api_key().is_err());
        assert_eq!(c.api_key().unwrap_err().exit_code(), 3);
        assert!(c.cache);
    }

    #[test]
    fn env_beats_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "base_url = \"http://file\"\nretain = true\n").unwrap();
        let env = |k: &str| match k {
            "YASUMARO_BASE_URL" => Some("http://env".to_string()),
            "YASUMARO_RETAIN" => Some("false".to_string()),
            _ => None,
        };
        let c = Config::load_from(Some(&p), env).unwrap();
        assert_eq!(c.base_url, "http://env");
        assert_eq!(c.retain, Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn key_in_readable_file_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "api_key = \"jpo_live_x\"\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = Config::load_from(Some(&p), none).unwrap_err();
        assert_eq!(e.exit_code(), 3);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let c = Config::load_from(Some(&p), none).unwrap();
        assert_eq!(c.api_key().unwrap(), "jpo_live_x");
    }

    #[test]
    fn unknown_fields_are_errors() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "apikey = \"typo\"\n").unwrap();
        assert!(Config::load_from(Some(&p), none).is_err());
    }
}
