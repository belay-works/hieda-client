//! yasumaro — Yasumaro(日本語 OCR の API)の CLI と MCP サーバー。
//!
//! 終わりの番号: 0 = 成功 / 2 = 使い方・画像の誤り / 3 = キーの誤り / 4 = 払えない・上限 / 5 = 推論の失敗・時間切れ・通信。
//! 何枚も読んだときは、失敗したもののうちいちばん大きい番号。

mod mcp;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use clap::{Args, Parser, Subcommand};
use yasumaro::batch::{self, Outcome, ReadOptions, StateFile};
use yasumaro::cache::Cache;
use yasumaro::config::Config;
use yasumaro::output::{self, Format};
use yasumaro::prepare::{self, PrepareOptions, Rect};
use yasumaro::{Client, Error, OcrOptions};

const AFTER_HELP: &str = "終わりの番号: 0 = 成功 / 2 = 使い方・画像の誤り / 3 = キーの誤り / 4 = 払えない・上限 / 5 = 推論の失敗・時間切れ・通信\n\
環境変数: YASUMARO_API_KEY(API キー)・YASUMARO_BASE_URL(接続先)・YASUMARO_RETAIN(false で保持しない)・YASUMARO_CONFIG・YASUMARO_CACHE_DIR";

#[derive(Parser)]
#[command(name = "yasumaro", version, about = "Yasumaro(日本語の手書き・レシート・印刷を行ごとに読む OCR の API)の CLI", after_help = AFTER_HELP)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 画像を読む(ファイル・フォルダ・glob。何枚でも)
    Ocr(OcrArgs),
    /// クレジットの残り
    Usage,
    /// 送る画像だけを作る(API は呼ばない。縮め方や塗りつぶしを確かめる)
    Prepare(PrepareArgs),
    /// MCP サーバー(stdio)。ツール ocr_image・ocr_files・usage
    Mcp,
    /// 使う設定の場所と中身(キーは出さない)
    Config,
}

#[derive(Args, Clone)]
struct PrepArgs {
    /// 長い辺がこれを超えたら縮める(既定は 4 MB を超えたときだけ縮める)
    #[arg(long, value_name = "PX")]
    max_side: Option<u32>,
    /// 4 MB に収めるために縮めるときの、長い辺の下限
    #[arg(long, value_name = "PX", default_value_t = 2240)]
    min_side: u32,
    /// 黒で塗りつぶして送る矩形 x0,y0,x1,y1(元の画像の画素。何度でも)
    #[arg(long, value_name = "X0,Y0,X1,Y1")]
    mask: Vec<Rect>,
}

impl PrepArgs {
    fn options(&self) -> PrepareOptions {
        PrepareOptions {
            max_side: self.max_side,
            min_side: self.min_side,
            masks: self.mask.clone(),
            ..Default::default()
        }
    }
}

#[derive(Args)]
struct OcrArgs {
    /// 画像のファイル・フォルダ・glob(PNG・JPEG・WebP)
    #[arg(required = true)]
    inputs: Vec<String>,
    /// text = 文字だけ / lines = 信頼度<TAB>h|v<TAB>文字 / json = 応答 / md = 図・表・本文に分けた Markdown(layout を自動で付ける)/ hocr / alto / csv = 行の一覧
    #[arg(short, long, default_value = "text", value_parser = clap::builder::PossibleValuesParser::new(Format::ALL))]
    format: String,
    /// 図・表・本文のブロックも求める(1 ページ 4 秒ほど遅くなる)
    #[arg(long)]
    layout: bool,
    /// 1 枚ずつファイルに書くフォルダ(<名前>.<形式の拡張子>)。無ければ標準出力
    #[arg(short, long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// 同時に送る数(既定 4。設定ファイルの jobs)
    #[arg(short, long, value_name = "N")]
    jobs: Option<usize>,
    /// 送った画像と結果をサーバーに保持させない(X-Jpo-Retain: false)
    #[arg(long, conflicts_with = "retain")]
    no_retain: bool,
    /// 保持させる(X-Jpo-Retain: true。設定で「保持しない」を既定にしたときに、この回だけ戻す)
    #[arg(long)]
    retain: bool,
    /// 手元のキャッシュを使わない(同じ画像でも送り直してクレジットを使う)
    #[arg(long)]
    no_cache: bool,
    /// 続きからの記録のファイル(既定は --out のフォルダの .yasumaro-state.jsonl)
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// 続きからの記録を使わない(全部読み直す。キャッシュは使う)
    #[arg(long)]
    no_resume: bool,
    /// 進み具合を出さない
    #[arg(short, long)]
    quiet: bool,
    #[command(flatten)]
    prep: PrepArgs,
}

#[derive(Args)]
struct PrepareArgs {
    input: PathBuf,
    /// 書き出す先
    #[arg(short, long)]
    output: PathBuf,
    #[command(flatten)]
    prep: PrepArgs,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let r = match cli.cmd {
        Cmd::Ocr(a) => cmd_ocr(a),
        Cmd::Usage => cmd_usage(),
        Cmd::Prepare(a) => cmd_prepare(a),
        Cmd::Mcp => mcp::serve().map(|_| 0),
        Cmd::Config => cmd_config(),
    };
    match r {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("yasumaro: {e}");
            ExitCode::from(e.exit_code() as u8)
        }
    }
}

fn client(cfg: &Config) -> Result<Client, Error> {
    Ok(Client::new(&cfg.base_url, cfg.api_key()?))
}

fn cmd_usage() -> Result<i32, Error> {
    let cfg = Config::load()?;
    let u = client(&cfg)?.usage()?;
    println!("{}", serde_json::to_string(&u).unwrap());
    Ok(0)
}

fn cmd_config() -> Result<i32, Error> {
    let cfg = Config::load()?;
    println!(
        "config_file = {}",
        Config::default_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    println!("config_file_loaded = {}", cfg.file.is_some());
    println!(
        "api_key = {}",
        if cfg.has_api_key() {
            "(set)"
        } else {
            "(not set)"
        }
    );
    println!("base_url = {}", cfg.base_url);
    println!(
        "retain = {}",
        cfg.retain
            .map(|r| r.to_string())
            .unwrap_or_else(|| "(server default)".into())
    );
    println!(
        "cache = {}",
        if cfg.cache {
            Cache::default_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default()
        } else {
            "(off)".into()
        }
    );
    Ok(0)
}

fn cmd_prepare(a: PrepareArgs) -> Result<i32, Error> {
    let input = fs::read(&a.input)?;
    let p = prepare::prepare(&input, &a.prep.options())?;
    fs::write(&a.output, &p.bytes)?;
    println!(
        "{} → {}: {} {}x{}(元 {}x{})・{:.2} MB・作り直し {}・sha256 {}",
        a.input.display(),
        a.output.display(),
        p.content_type,
        p.width,
        p.height,
        p.orig_width,
        p.orig_height,
        p.bytes.len() as f64 / 1048576.0,
        if p.reencoded {
            "あり"
        } else {
            "なし(メタデータだけ抜いた)"
        },
        p.sha256
    );
    Ok(0)
}

/// 出力のファイル名を決める(同じ名前がぶつかったら拡張子も残す。それでもぶつかれば番号を付ける)
fn output_names(items: &[PathBuf], ext: &str) -> Vec<String> {
    let stem = |p: &PathBuf| {
        p.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into())
    };
    let mut count: HashMap<String, usize> = HashMap::new();
    for p in items {
        *count.entry(stem(p)).or_default() += 1;
    }
    let mut used: HashMap<String, usize> = HashMap::new();
    items
        .iter()
        .map(|p| {
            let base = if count[&stem(p)] > 1 {
                p.file_name().unwrap().to_string_lossy().into_owned()
            } else {
                stem(p)
            };
            let n = used.entry(base.clone()).or_default();
            *n += 1;
            if *n == 1 {
                format!("{base}.{ext}")
            } else {
                format!("{base}-{n}.{ext}")
            }
        })
        .collect()
}

struct Item {
    rendered: String,
    credits: Option<i64>,
    cached: bool,
}

fn cmd_ocr(a: OcrArgs) -> Result<i32, Error> {
    let cfg = Config::load()?;
    let fmt = Format::parse(&a.format).expect("clap checks the value");
    let items = batch::collect_inputs(&a.inputs)?;
    let multi = items.len() > 1;
    if a.out.is_none() && multi && matches!(fmt, Format::Hocr | Format::Alto) {
        return Err(Error::Usage(
            "hOCR・ALTO を何枚も出すときは --out でフォルダを指定する(1 枚ずつのファイルにする)"
                .into(),
        ));
    }
    if a.state.is_some() && a.out.is_none() {
        return Err(Error::Usage(
            "--state は --out と一緒に使う(読んだ結果をファイルに書いたものだけを記録する)".into(),
        ));
    }
    let client = client(&cfg)?;
    let retain = if a.no_retain {
        Some(false)
    } else if a.retain {
        Some(true)
    } else {
        cfg.retain
    };
    let cache = if a.no_cache || !cfg.cache {
        None
    } else {
        Cache::default_dir().map(Cache::new)
    };
    let ropts = ReadOptions {
        prepare: a.prep.options(),
        ocr: OcrOptions {
            layout: a.layout || fmt.needs_layout(),
            retain,
        },
        cache,
    };

    if let Some(o) = &a.out {
        fs::create_dir_all(o)?;
    }
    let names = output_names(&items, fmt.extension());
    let index: HashMap<&Path, usize> = items
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_path(), i))
        .collect();
    let state = match (&a.out, a.no_resume) {
        (Some(o), false) => Some(StateFile::open(
            a.state
                .clone()
                .unwrap_or_else(|| o.join(".yasumaro-state.jsonl")),
        )?),
        _ => None,
    };
    let out_path = |p: &Path| a.out.as_ref().map(|o| o.join(&names[index[p]]));

    let n = items.len();
    let progress = !a.quiet && (multi || a.out.is_some());
    let emitted = Mutex::new((0usize, BTreeMap::<usize, String>::new(), false));
    let jobs = a.jobs.or(cfg.jobs).unwrap_or(batch::DEFAULT_JOBS);

    let results = batch::run(
        &items,
        jobs,
        |p| {
            let (Some(st), Some(op)) = (&state, out_path(p)) else {
                return false;
            };
            op.exists()
                && fs::read(p)
                    .map(|b| st.is_done(p, &prepare::sha256_hex(&b)))
                    .unwrap_or(false)
        },
        |p| {
            let r = batch::read_one(&client, p, &ropts)?;
            let name = p.to_string_lossy();
            let rendered = match (fmt, a.out.is_some(), multi) {
                (Format::Csv, false, _) => output::to_csv(&r.body, &name, false),
                (Format::Json, false, true) => {
                    serde_json::json!({"file": name, "result": r.body}).to_string() + "\n"
                }
                _ => output::render(fmt, &r.body, &name),
            };
            if let Some(op) = out_path(p) {
                write_atomic(&op, rendered.as_bytes())?;
                if let Some(st) = &state {
                    st.mark_done(p, &r.file_sha256)?;
                }
            }
            Ok(Item {
                rendered,
                credits: r.credits,
                cached: r.cached,
            })
        },
        |i, o| {
            let p = &items[i];
            if progress {
                let msg = match o {
                    Outcome::Done(it) if it.cached => "キャッシュから(クレジット 0)".to_string(),
                    Outcome::Done(it) => format!(
                        "読んだ(クレジット {})",
                        it.credits.map(|c| c.to_string()).unwrap_or("?".into())
                    ),
                    Outcome::Skipped => "読み終えていたので飛ばした".into(),
                    Outcome::Cancelled => "送らなかった(先に止める誤りが出た)".into(),
                    Outcome::Failed(e) => format!("失敗: {e}"),
                };
                let dest = match (o, out_path(p)) {
                    (Outcome::Done(_), Some(op)) => format!(" → {}", op.display()),
                    _ => String::new(),
                };
                eprintln!("[{}/{n}] {}{dest}: {msg}", i + 1, p.display());
            } else if let Outcome::Failed(e) = o {
                eprintln!("{}: {e}", p.display());
            }
            if a.out.is_some() {
                return;
            }
            // 標準出力には入力の順に出す(先のものが終わるまで後ろのものは待たせる)
            let mut g = emitted.lock().unwrap();
            let text = match o {
                Outcome::Done(it) => {
                    let mut s = String::new();
                    if multi && !matches!(fmt, Format::Csv | Format::Json) {
                        s.push_str(&format!("==> {} <==\n", p.display()));
                    }
                    s.push_str(&it.rendered);
                    s
                }
                _ => String::new(),
            };
            g.1.insert(i, text);
            let mut stdout = std::io::stdout().lock();
            loop {
                let next = g.0;
                let Some(t) = g.1.remove(&next) else { break };
                if fmt == Format::Csv && !g.2 {
                    let _ = stdout.write_all(output::CSV_HEADER.as_bytes());
                    g.2 = true;
                }
                let _ = stdout.write_all(t.as_bytes());
                g.0 += 1;
            }
            let _ = stdout.flush();
        },
    );

    let mut code = 0;
    let (mut read, mut cached, mut skipped, mut failed, mut cancelled, mut credits) =
        (0, 0, 0, 0, 0, 0i64);
    for r in &results {
        match r {
            Outcome::Done(it) if it.cached => cached += 1,
            Outcome::Done(it) => {
                read += 1;
                credits += it.credits.unwrap_or(0);
            }
            Outcome::Skipped => skipped += 1,
            Outcome::Cancelled => cancelled += 1,
            Outcome::Failed(e) => {
                failed += 1;
                code = code.max(e.exit_code());
            }
        }
    }
    if progress && multi {
        eprintln!(
            "読んだ {read}・キャッシュ {cached}・飛ばした {skipped}・失敗 {failed}・送らなかった {cancelled}・クレジット {credits}"
        );
    }
    Ok(code)
}

fn write_atomic(p: &Path, b: &[u8]) -> std::io::Result<()> {
    let tmp = p.with_file_name(format!(".{}.tmp", p.file_name().unwrap().to_string_lossy()));
    fs::write(&tmp, b)?;
    fs::rename(tmp, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_avoid_collisions() {
        let items: Vec<PathBuf> = ["a/x.jpg", "b/x.png", "c/y.jpg", "d/x.png"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            output_names(&items, "txt"),
            ["x.jpg.txt", "x.png.txt", "y.txt", "x.png-2.txt"]
        );
    }
}
