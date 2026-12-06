//! CLI をモックのサーバーに当てる結合試験(まとめて読む・続きから・出力・終わりの番号・MCP)。

#[path = "../../hieda/tests/common/mod.rs"]
mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{Mock, Reply, ok_lines, png};
use serde_json::{Value, json};

struct Env {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
}

impl Env {
    fn new() -> Env {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        std::fs::create_dir_all(root.join("imgs/sub")).unwrap();
        std::fs::write(root.join("imgs/a.png"), png(40, 30, 10)).unwrap();
        std::fs::write(root.join("imgs/b.png"), png(40, 30, 20)).unwrap();
        std::fs::write(root.join("imgs/sub/c.png"), png(40, 30, 30)).unwrap();
        Env { _dir: d, root }
    }

    fn cmd(&self, m: &Mock, key: Option<&str>) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_hieda"));
        // env_clear はしない(Windows は SYSTEMROOT などが無いと通信できない)。このツールの変数だけを外す
        c.current_dir(&self.root)
            .env_remove("HIEDA_API_KEY")
            .env_remove("HIEDA_RETAIN")
            .env("HIEDA_BASE_URL", &m.url)
            .env("HIEDA_CACHE_DIR", self.root.join("cache"))
            .env("HIEDA_CONFIG", self.root.join("no-config.toml"));
        if let Some(k) = key {
            c.env("HIEDA_API_KEY", k);
        }
        c
    }
}

fn run(mut c: Command, args: &[&str]) -> Output {
    c.args(args).output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn reads_a_folder_to_stdout_in_order() {
    let e = Env::new();
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    let o = run(e.cmd(&m, Some("hieda_live_t")), &["ocr", "imgs", "-j", "3"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let s = stdout(&o);
    let heads: Vec<&str> = s.lines().filter(|l| l.starts_with("==>")).collect();
    assert_eq!(heads.len(), 3);
    assert!(
        heads[0].contains("a.png") && heads[1].contains("b.png") && heads[2].contains("c.png"),
        "{heads:?}"
    );
    assert!(s.contains("買い物メモ\n牛乳 2本\n"));
    assert_eq!(m.count(), 3);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("[1/3]") && err.contains("クレジット 3"),
        "{err}"
    );
}

#[test]
fn cache_and_resume_do_not_pay_twice() {
    let e = Env::new();
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs", "--out", "out", "--format", "json"],
    );
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(m.count(), 3);
    let j: Value =
        serde_json::from_str(&std::fs::read_to_string(e.root.join("out/a.json")).unwrap()).unwrap();
    assert_eq!(j["lines"][0]["text"], "買い物メモ");
    // 2 回目: 続きからの記録で飛ばす(要求なし)
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs", "--out", "out", "--format", "json"],
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("飛ばした 3"));
    assert_eq!(m.count(), 3);
    // 記録を使わなくても、キャッシュから出す(要求なし)
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &[
            "ocr",
            "imgs",
            "--out",
            "out",
            "--format",
            "json",
            "--no-resume",
        ],
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("キャッシュ 3"));
    assert_eq!(m.count(), 3);
    // どちらも切れば送る
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs/a.png", "--no-resume", "--no-cache"],
    );
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(m.count(), 4);
}

#[test]
fn resume_after_a_stop() {
    let e = Env::new();
    // 2 枚目でキーが無効になる → 残りは送らない(終わりの番号 3)
    let m = Mock::start(|n, _| {
        if n == 1 {
            Reply::json(
                403,
                json!({"message": "Forbidden", "error": {"code": "revoked_key", "message": "無効"}}),
            )
        } else {
            Reply::json(200, ok_lines())
        }
    });
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs", "--out", "out", "-j", "1", "--no-cache"],
    );
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(m.count(), 2);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("revoked_key") && err.contains("送らなかった 1"),
        "{err}"
    );
    // 直ったあと: 1 枚目は飛ばし、残りの 2 枚だけ送る
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs", "--out", "out", "-j", "1", "--no-cache"],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(m.count(), 4);
    assert!(Path::new(&e.root.join("out/c.txt")).exists());
}

#[test]
fn no_retain_sends_header_and_csv_has_one_header() {
    let e = Env::new();
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &[
            "ocr",
            "imgs/a.png",
            "imgs/b.png",
            "--format",
            "csv",
            "--no-retain",
            "-q",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(m.last().header("x-hieda-retain"), Some("false"));
    let s = stdout(&o);
    assert_eq!(s.matches("file,index,text").count(), 1);
    assert_eq!(s.lines().count(), 5);
    assert!(o.stderr.is_empty());
}

#[test]
fn retain_false_from_environment() {
    let e = Env::new();
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    let mut c = e.cmd(&m, Some("hieda_live_t"));
    c.env("HIEDA_RETAIN", "false");
    run(c, &["ocr", "imgs/a.png", "--no-cache"]);
    assert_eq!(m.last().header("x-hieda-retain"), Some("false"));
    let mut c = e.cmd(&m, Some("hieda_live_t"));
    c.env("HIEDA_RETAIN", "false");
    run(c, &["ocr", "imgs/a.png", "--no-cache", "--retain"]);
    assert_eq!(m.last().header("x-hieda-retain"), Some("true"));
}

#[test]
fn md_asks_for_layout() {
    let e = Env::new();
    let m = Mock::start(|_, _| {
        let mut b = ok_lines();
        b["blocks"] = json!([{"type": "title", "order": 0, "bbox": [0, 0, 1, 1], "text": "買い物メモ", "lines": [0]}]);
        Reply::json(200, b)
    });
    let o = run(
        e.cmd(&m, Some("hieda_live_t")),
        &["ocr", "imgs/a.png", "--format", "md"],
    );
    assert_eq!(m.last().url, "/v1/ocr?format=lines&layout=true");
    assert_eq!(stdout(&o), "## 買い物メモ\n");
}

#[test]
fn exit_codes() {
    let e = Env::new();
    let m = Mock::start(|_, _| {
        Reply::json(
            402,
            json!({"error": {"code": "payment_required", "message": "残りが無い"}}),
        )
    });
    // キーが無い = 3(要求なし)
    let o = run(e.cmd(&m, None), &["ocr", "imgs/a.png"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(m.count(), 0);
    // 画像でない = 2
    std::fs::write(e.root.join("x.png"), b"not an image").unwrap();
    assert_eq!(
        run(e.cmd(&m, Some("k")), &["ocr", "x.png"]).status.code(),
        Some(2)
    );
    // 無いファイル = 2
    assert_eq!(
        run(e.cmd(&m, Some("k")), &["ocr", "missing.png"])
            .status
            .code(),
        Some(2)
    );
    // 払えない = 4
    let o = run(e.cmd(&m, Some("k")), &["ocr", "imgs/a.png"]);
    assert_eq!(o.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&o.stderr).contains("x-request-id: req-test"));
}

#[test]
fn prepare_writes_masked_image_without_calling_api() {
    let e = Env::new();
    let m = Mock::start(|_, _| Reply::json(500, json!({})));
    let o = run(
        e.cmd(&m, None),
        &[
            "prepare",
            "imgs/a.png",
            "-o",
            "masked.png",
            "--mask",
            "0,0,10,10",
        ],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let img = image::load_from_memory(&std::fs::read(e.root.join("masked.png")).unwrap())
        .unwrap()
        .into_rgb8();
    assert_eq!(img.get_pixel(5, 5).0, [0, 0, 0]);
    assert_eq!(img.get_pixel(20, 20).0, [10, 10, 10]);
    assert_eq!(m.count(), 0);
}

#[test]
fn mcp_over_stdio() {
    let e = Env::new();
    let m = Mock::start(|_, s| {
        if s.url == "/v1/usage" {
            Reply::json(
                200,
                json!({"free_remaining": 5, "prepaid_remaining": 0, "metered_this_month": 0}),
            )
        } else {
            Reply::json(200, ok_lines())
        }
    });
    let mut child = e
        .cmd(&m, Some("hieda_live_t"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let msgs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ocr_image", "arguments": {"path": "imgs/a.png", "format": "lines", "retain": false}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ocr_files", "arguments": {"paths": ["imgs"], "max_files": 2}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "usage", "arguments": {}}}),
    ];
    {
        let mut stdin = child.stdin.take().unwrap();
        for msg in &msgs {
            writeln!(stdin, "{msg}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4, "通知には答えない");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["isError"], false);
    assert_eq!(
        replies[1]["result"]["content"][0]["text"],
        "0.980\th\t買い物メモ\n0.750\th\t牛乳 2本\n"
    );
    assert_eq!(
        m.seen.lock().unwrap()[0].header("x-hieda-retain"),
        Some("false")
    );
    // 3 枚あるのに max_files = 2 → 誤り(送らない)
    assert_eq!(replies[2]["result"]["isError"], true);
    assert!(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("max_files")
    );
    assert_eq!(
        replies[3]["result"]["content"][0]["text"],
        "{\"free_remaining\":5,\"prepaid_remaining\":0,\"metered_this_month\":0}"
    );
    assert_eq!(m.count(), 2);
}
