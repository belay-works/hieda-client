//! まとめて読む。
//!
//! - [`collect_inputs`] — ファイル・フォルダ(中の画像を名前の順に、下の階層も)・glob(`*.jpg` など。Windows の
//!   シェルは展開しないので、こちらで展開する)を、重ならないファイルの一覧にする
//! - [`read_one`] — 1 枚を読む(下ごしらえ → キャッシュ → API → 位置を元の画像の画素に直す)
//! - [`run`] — 同時の数を決めて読む。キーや残高の誤り(ほかのファイルでも同じになるもの)が出たら、残りは送らない
//! - [`StateFile`]: 途中で止まっても続きから読むための記録(1 行 1 ファイルの JSON。読み終えて書き出したものを足していく)

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::Value;

use crate::cache::Cache;
use crate::client::{Client, OcrOptions};
use crate::error::Error;
use crate::output;
use crate::prepare::{self, PrepareOptions};

/// 同時に送る数の既定。サーバーはアカウントごとに同時 2 件まで(超えると 429 `too_many_concurrent`)なので 2 に合わせる。
/// 2026-11-19 にはサーバーの不具合(同時に送ると行の文字が入れ替わる)で一時 1 にしていた
pub const DEFAULT_JOBS: usize = 2;

const IMAGE_EXT: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

fn is_image_name(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

/// 引数をファイルの一覧にする(引数の順。同じファイルは 1 度だけ)
pub fn collect_inputs<S: AsRef<str>>(args: &[S]) -> Result<Vec<PathBuf>, Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf, out: &mut Vec<PathBuf>| {
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(p);
        }
    };
    for a in args {
        let a = a.as_ref();
        let p = Path::new(a);
        if p.is_dir() {
            let mut found = BTreeSet::new();
            walk(p, &mut found)?;
            if found.is_empty() {
                return Err(Error::Usage(format!("{a}: 画像(PNG・JPEG・WebP)が無い")));
            }
            for f in found {
                push(f, &mut out);
            }
        } else if p.exists() {
            push(p.to_path_buf(), &mut out);
        } else if a.contains(['*', '?', '[']) {
            let mut n = 0;
            let paths = glob::glob(a)
                .map_err(|e| Error::Usage(format!("{a}: glob の書き方の誤り: {e}")))?;
            let mut v: Vec<PathBuf> = paths
                .filter_map(Result::ok)
                .filter(|p| p.is_file())
                .collect();
            v.sort();
            for f in v {
                n += 1;
                push(f, &mut out);
            }
            if n == 0 {
                return Err(Error::Usage(format!("{a}: 当てはまるファイルが無い")));
            }
        } else {
            return Err(Error::Usage(format!("{a}: ファイルが無い")));
        }
    }
    Ok(out)
}

fn walk(dir: &Path, found: &mut BTreeSet<PathBuf>) -> Result<(), Error> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let ft = e.file_type()?;
        if ft.is_dir() {
            if !p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            {
                walk(&p, found)?;
            }
        } else if ft.is_file() && is_image_name(&p) {
            found.insert(p);
        }
    }
    Ok(())
}

/// 1 枚の読み方
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    pub prepare: PrepareOptions,
    pub ocr: OcrOptions,
    pub cache: Option<Cache>,
}

/// 1 枚を読んだ結果
#[derive(Debug, Clone)]
pub struct ReadResult {
    /// 応答(位置は元の画像の画素)
    pub body: Value,
    /// 元のファイルの SHA-256(続きからの記録に使う)
    pub file_sha256: String,
    /// キャッシュから出したか(クレジットを使っていない)
    pub cached: bool,
    pub credits: Option<i64>,
    pub request_id: Option<String>,
    pub retained: Option<bool>,
    /// 下ごしらえで作り直したか・送った大きさ
    pub reencoded: bool,
    pub sent_bytes: usize,
}

/// 1 枚を読む
pub fn read_one(client: &Client, path: &Path, opts: &ReadOptions) -> Result<ReadResult, Error> {
    let input = fs::read(path)?;
    read_bytes(client, &input, opts)
}

/// 画像のバイト列を読む
pub fn read_bytes(client: &Client, input: &[u8], opts: &ReadOptions) -> Result<ReadResult, Error> {
    let file_sha256 = prepare::sha256_hex(input);
    let p = prepare::prepare(input, &opts.prepare)?;
    let (sx, sy) = p.scale();
    let finish = |mut body: Value| {
        output::rescale(&mut body, sx, sy, p.orig_width, p.orig_height);
        body
    };
    if let Some(c) = &opts.cache
        && let Some(body) = c.get(&p.sha256, opts.ocr.layout)
    {
        return Ok(ReadResult {
            body: finish(body),
            file_sha256,
            cached: true,
            credits: Some(0),
            request_id: None,
            retained: None,
            reencoded: p.reencoded,
            sent_bytes: p.bytes.len(),
        });
    }
    let o = client.ocr(&p.bytes, p.content_type, &opts.ocr)?;
    if let Some(c) = &opts.cache {
        // 置けなくても読めた結果は返す(キャッシュは手助けなので)
        let _ = c.put(&p.sha256, opts.ocr.layout, &o.body);
    }
    let credits = o.credits();
    Ok(ReadResult {
        body: finish(o.body),
        file_sha256,
        cached: false,
        credits,
        request_id: o.request_id,
        retained: o.retained,
        reencoded: p.reencoded,
        sent_bytes: p.bytes.len(),
    })
}

/// 1 つの項目の終わり方
#[derive(Debug)]
pub enum Outcome<T> {
    Done(T),
    Failed(Error),
    /// 続きからの記録で、読み終えていたので飛ばした
    Skipped,
    /// 先に止める誤りが出たので送らなかった
    Cancelled,
}

/// 同時に `jobs` 個ずつ、`work` で読む。`skip` が true の項目は飛ばす。終わるたびに `on_done(番号, 結果)` を呼ぶ
/// (呼ぶ順は終わった順。結果は入力の順に並べて返す)。
pub fn run<T: Send, F, S, D>(
    items: &[PathBuf],
    jobs: usize,
    skip: S,
    work: F,
    on_done: D,
) -> Vec<Outcome<T>>
where
    F: Fn(&Path) -> Result<T, Error> + Sync,
    S: Fn(&Path) -> bool + Sync,
    D: Fn(usize, &Outcome<T>) + Sync,
{
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let results: Mutex<Vec<Option<Outcome<T>>>> =
        Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, 16).min(items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(p) = items.get(i) else { break };
                    let r = if stop.load(Ordering::SeqCst) {
                        Outcome::Cancelled
                    } else if skip(p) {
                        Outcome::Skipped
                    } else {
                        match work(p) {
                            Ok(t) => Outcome::Done(t),
                            Err(e) => {
                                if matches!(&e, Error::Api(a) if a.stops_batch())
                                    || matches!(e, Error::Config(_))
                                {
                                    stop.store(true, Ordering::SeqCst);
                                }
                                Outcome::Failed(e)
                            }
                        }
                    };
                    on_done(i, &r);
                    results.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.unwrap_or(Outcome::Cancelled))
        .collect()
}

/// 続きから読むための記録
#[derive(Debug)]
pub struct StateFile {
    path: PathBuf,
    done: Mutex<HashSet<(String, String)>>,
}

impl StateFile {
    /// 読む(無ければ空)。壊れた行は飛ばす(書きかけで止まった最後の行など)
    pub fn open(path: impl Into<PathBuf>) -> Result<StateFile, Error> {
        let path = path.into();
        let mut done = HashSet::new();
        if let Ok(s) = fs::read_to_string(&path) {
            for line in s.lines() {
                if let Ok(v) = serde_json::from_str::<Value>(line)
                    && let (Some(p), Some(h)) = (
                        v.get("path").and_then(Value::as_str),
                        v.get("sha256").and_then(Value::as_str),
                    )
                {
                    done.insert((p.to_string(), h.to_string()));
                }
            }
        }
        Ok(StateFile {
            path,
            done: Mutex::new(done),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.done.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 読み終えているか(同じ名前でも中身が変わっていれば読み直す)
    pub fn is_done(&self, path: &Path, sha256: &str) -> bool {
        self.done
            .lock()
            .unwrap()
            .contains(&(path.to_string_lossy().into_owned(), sha256.to_string()))
    }

    /// 読み終えたことを記録する(1 行足す)
    pub fn mark_done(&self, path: &Path, sha256: &str) -> Result<(), Error> {
        let key = (path.to_string_lossy().into_owned(), sha256.to_string());
        let mut g = self.done.lock().unwrap();
        if let Some(d) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(d)?;
        }
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{}", serde_json::json!({"path": key.0, "sha256": key.1}))?;
        g.insert(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ApiError;

    #[test]
    fn collects_files_dirs_and_globs_once() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        fs::create_dir_all(root.join("sub/deeper")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        for f in [
            "b.jpg",
            "a.PNG",
            "note.txt",
            "sub/c.webp",
            "sub/deeper/d.jpeg",
            ".hidden/e.png",
        ] {
            fs::write(root.join(f), b"x").unwrap();
        }
        let dir = root.to_string_lossy().to_string();
        let got = collect_inputs(&[dir.clone(), format!("{dir}/*.jpg")]).unwrap();
        let names: Vec<String> = got
            .iter()
            .map(|p| {
                p.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, ["a.PNG", "b.jpg", "sub/c.webp", "sub/deeper/d.jpeg"]);
        assert!(collect_inputs(&[format!("{dir}/*.gif")]).is_err());
        assert!(collect_inputs(&[format!("{dir}/missing.png")]).is_err());
    }

    #[test]
    fn run_keeps_input_order_and_stops_on_key_errors() {
        let items: Vec<PathBuf> = (0..6).map(|i| PathBuf::from(format!("{i}.png"))).collect();
        let r = run(
            &items,
            1,
            |p| p == Path::new("1.png"),
            |p| {
                if p == Path::new("3.png") {
                    Err(Error::Api(ApiError {
                        status: 403,
                        code: "invalid_key".into(),
                        message: String::new(),
                        request_id: None,
                        retry_after: None,
                    }))
                } else {
                    Ok(p.to_string_lossy().to_string())
                }
            },
            |_, _| {},
        );
        assert!(matches!(&r[0], Outcome::Done(s) if s == "0.png"));
        assert!(matches!(r[1], Outcome::Skipped));
        assert!(matches!(&r[2], Outcome::Done(s) if s == "2.png"));
        assert!(matches!(r[3], Outcome::Failed(_)));
        assert!(matches!(r[4], Outcome::Cancelled));
        assert!(matches!(r[5], Outcome::Cancelled));
    }

    #[test]
    fn run_in_parallel_returns_every_item() {
        let items: Vec<PathBuf> = (0..20).map(|i| PathBuf::from(format!("{i}"))).collect();
        let seen = AtomicUsize::new(0);
        let r = run(
            &items,
            4,
            |_| false,
            |p| Ok::<_, Error>(p.to_path_buf()),
            |_, _| {
                seen.fetch_add(1, Ordering::SeqCst);
            },
        );
        assert_eq!(seen.load(Ordering::SeqCst), 20);
        for (i, o) in r.iter().enumerate() {
            assert!(matches!(o, Outcome::Done(p) if p == &items[i]));
        }
    }

    #[test]
    fn state_file_resumes() {
        let d = tempfile::tempdir().unwrap();
        let sp = d.path().join("state.jsonl");
        let s = StateFile::open(&sp).unwrap();
        assert!(s.is_empty());
        s.mark_done(Path::new("a.png"), "h1").unwrap();
        // 書きかけの行が残っていても読める
        fs::OpenOptions::new()
            .append(true)
            .open(&sp)
            .unwrap()
            .write_all(b"{\"path\":\"b.p")
            .unwrap();
        let s2 = StateFile::open(&sp).unwrap();
        assert!(s2.is_done(Path::new("a.png"), "h1"));
        assert!(
            !s2.is_done(Path::new("a.png"), "h2"),
            "中身が変わったら読み直す"
        );
        assert!(!s2.is_done(Path::new("b.png"), "h1"));
    }
}
