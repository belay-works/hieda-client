//! 同じ画像に二度払わないための手元のキャッシュ。
//!
//! 鍵は「送る画像(下ごしらえの後)の SHA-256」と「layout の有無」。応答の JSON をそのまま置く。
//! layout=true の結果は layout=false の結果を含むので、layout=false で引いて無ければ layout=true の方も見る。
//! 場所は `YASUMARO_CACHE_DIR`、無ければ OS のキャッシュの場所(Linux は `$XDG_CACHE_HOME/yasumaro`、
//! 無ければ `~/.cache/yasumaro`。macOS は `~/Library/Caches/yasumaro`、Windows は `%LOCALAPPDATA%\yasumaro`)。
//! 中身は読んだ文字そのものなので、ファイルは 600(Unix)で作る。消すときはフォルダごと消してよい。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Cache { dir: dir.into() }
    }

    /// 既定の場所
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os("YASUMARO_CACHE_DIR").filter(|d| !d.is_empty()) {
            return Some(PathBuf::from(d));
        }
        dirs::cache_dir().map(|d| d.join("yasumaro"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, sha256: &str, layout: bool) -> PathBuf {
        let sub = sha256.get(..2).unwrap_or("00");
        self.dir.join("v1").join(sub).join(format!(
            "{sha256}-{}.json",
            if layout { "layout" } else { "plain" }
        ))
    }

    /// 引く(壊れたファイルは無いものとして扱う)
    pub fn get(&self, sha256: &str, layout: bool) -> Option<Value> {
        let read = |l| {
            fs::read(self.path(sha256, l))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        };
        if layout {
            read(true)
        } else {
            read(false).or_else(|| read(true))
        }
    }

    /// 置く(書きかけを読まれないよう、別の名前に書いてから付け替える)
    pub fn put(&self, sha256: &str, layout: bool, body: &Value) -> std::io::Result<()> {
        let p = self.path(sha256, layout);
        let parent = p.parent().expect("cache path has a parent");
        fs::create_dir_all(parent)?;
        let tmp = parent.join(format!(
            ".{}.{}.tmp",
            p.file_name().unwrap().to_string_lossy(),
            std::process::id()
        ));
        {
            let mut f = open_private(&tmp)?;
            f.write_all(&serde_json::to_vec(body)?)?;
            f.sync_all().ok();
        }
        fs::rename(&tmp, &p)
    }
}

/// 持ち主だけが読めるファイルを作る(Unix は 600)
pub(crate) fn open_private(p: &Path) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn put_then_get() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::new(d.path());
        let sha = "ab".repeat(32);
        assert!(c.get(&sha, false).is_none());
        c.put(&sha, false, &json!({"lines": []})).unwrap();
        assert_eq!(c.get(&sha, false), Some(json!({"lines": []})));
        // layout=true は別の鍵
        assert!(c.get(&sha, true).is_none());
    }

    #[test]
    fn layout_result_serves_plain_request() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::new(d.path());
        let sha = "cd".repeat(32);
        c.put(&sha, true, &json!({"blocks": []})).unwrap();
        assert_eq!(c.get(&sha, false), Some(json!({"blocks": []})));
    }

    #[test]
    fn broken_file_is_a_miss() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::new(d.path());
        let sha = "ef".repeat(32);
        let p = c.path(&sha, false);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"{not json").unwrap();
        assert!(c.get(&sha, false).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let c = Cache::new(d.path());
        let sha = "01".repeat(32);
        c.put(&sha, false, &json!({})).unwrap();
        let mode = fs::metadata(c.path(&sha, false))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
