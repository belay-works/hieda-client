//! MCP サーバー(stdio。JSON-RPC 2.0 を 1 行に 1 つ)。
//!
//! ツール:
//! - `ocr_image`: 画像 1 枚を読む(path)
//! - `ocr_files`: ファイル・フォルダ・glob をまとめて読む(既定で 20 枚まで。多いときは max_files を上げる)
//! - `usage`: クレジットの残り
//!
//! キーなどの設定は CLI と同じ(環境変数か設定ファイル)。キャッシュも使う。
//! 標準出力は MCP の通信だけに使う。ログは標準エラーへ。

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yasumaro::batch::{self, Outcome, ReadOptions};
use yasumaro::cache::Cache;
use yasumaro::config::Config;
use yasumaro::output::{self, Format};
use yasumaro::prepare::{PrepareOptions, Rect};
use yasumaro::{Client, Error, OcrOptions};

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub fn serve() -> Result<(), Error> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}}),
            ),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// 1 通に答える(通知には答えない)
pub fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let v = if PROTOCOL_VERSIONS.contains(&asked) {
                asked
            } else {
                PROTOCOL_VERSIONS[0]
            };
            Ok(json!({
                "protocolVersion": v,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "yasumaro", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Yasumaro reads Japanese handwriting, receipts and printed documents line by line. Images are sent to the Yasumaro API and use the user's credits (1 page = 1 credit per 40 lines). Ask before sending personal or confidential images. Lines with confidence below 0.8 may be misread."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(match call(name, &args) {
                Ok((text, is_error)) => {
                    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
                }
                Err(e) => {
                    json!({"content": [{"type": "text", "text": format!("{e}\n(exit code {}: {})", e.exit_code(), meaning(e.exit_code()))}], "isError": true})
                }
            })
        }
        _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
}

fn meaning(code: i32) -> &'static str {
    match code {
        2 => "bad image or arguments; shrink images over 4 MB or change the format",
        3 => "API key problem; ask the user to check YASUMARO_API_KEY",
        4 => "out of credits or over a limit; tell the user and do not retry",
        _ => "inference failed, timed out or network error; retry once after a short wait",
    }
}

fn tools() -> Value {
    let format = json!({"type": "string", "enum": ["text", "lines", "json", "md", "csv", "hocr", "alto"], "default": "text",
        "description": "text = plain text; lines = confidence<TAB>h|v<TAB>text per line (v = vertical); json = full response with positions; md = blocks in reading order with tables as HTML (adds layout); csv = line list; hocr / alto = XML for other tools"});
    let common = |extra: Value| {
        let mut p = json!({
            "format": format,
            "layout": {"type": "boolean", "default": false, "description": "Also return figure / table / text blocks (about 4 s slower per page)"},
            "retain": {"type": "boolean", "description": "false = ask the server not to keep the image and result (X-Jpo-Retain: false). Omit to follow the key / account setting"}
        });
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        p
    };
    json!([
        {
            "name": "ocr_image",
            "description": "Read one Japanese image (PNG, JPEG or WebP; handwriting, receipts, printed pages, vertical text) and return its text. Uses 1 credit per 40 lines. Location metadata is removed before sending; images over 4 MB are shrunk.",
            "inputSchema": {"type": "object", "required": ["path"], "properties": common(json!({
                "path": {"type": "string", "description": "Path of the image file"},
                "masks": {"type": "array", "items": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 4, "maxItems": 4},
                          "description": "Rectangles [x0, y0, x1, y1] in image pixels to paint black before sending (e.g. hide a name)"}
            }))}
        },
        {
            "name": "ocr_files",
            "description": "Read several images: files, folders (images inside, recursively) or glob patterns. Results already read are served from a local cache at no cost. Tell the user how many pages will be read before calling this for many files.",
            "inputSchema": {"type": "object", "required": ["paths"], "properties": common(json!({
                "paths": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Files, folders or glob patterns"},
                "out_dir": {"type": "string", "description": "Write one file per image into this folder and return a summary instead of the text"},
                "max_files": {"type": "integer", "default": 20, "minimum": 1, "description": "Refuse when more files than this match (protects the user's credits)"}
            }))}
        },
        {
            "name": "usage",
            "description": "Remaining credits of the API key owner (free_remaining, prepaid_remaining, metered_this_month).",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}

fn setup(args: &Value, masks: Vec<Rect>) -> Result<(Client, ReadOptions, Format), Error> {
    let cfg = Config::load()?;
    let fmt = match args.get("format").and_then(Value::as_str) {
        None => Format::Text,
        Some(s) => Format::parse(s).ok_or_else(|| {
            Error::Usage(format!("format must be one of {}", Format::ALL.join(", ")))
        })?,
    };
    let layout = args.get("layout").and_then(Value::as_bool).unwrap_or(false) || fmt.needs_layout();
    let retain = args.get("retain").and_then(Value::as_bool).or(cfg.retain);
    let cache = if cfg.cache {
        Cache::default_dir().map(Cache::new)
    } else {
        None
    };
    let client = Client::new(&cfg.base_url, cfg.api_key()?);
    Ok((
        client,
        ReadOptions {
            prepare: PrepareOptions {
                masks,
                ..Default::default()
            },
            ocr: OcrOptions { layout, retain },
            cache,
        },
        fmt,
    ))
}

fn call(name: &str, args: &Value) -> Result<(String, bool), Error> {
    match name {
        "usage" => {
            let cfg = Config::load()?;
            let u = Client::new(&cfg.base_url, cfg.api_key()?).usage()?;
            Ok((serde_json::to_string(&u).unwrap(), false))
        }
        "ocr_image" => {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Usage("path is required".into()))?;
            let masks = parse_masks(args.get("masks"))?;
            let (client, ropts, fmt) = setup(args, masks)?;
            let r = batch::read_one(&client, Path::new(path), &ropts)?;
            let mut s = output::render(fmt, &r.body, path);
            if r.body
                .get("lines")
                .and_then(Value::as_array)
                .is_some_and(|l| l.is_empty())
            {
                s.push_str("(no lines were read: the image may be blank, a photo without text, or the text is too small)\n");
            }
            Ok((s, false))
        }
        "ocr_files" => {
            let paths: Vec<String> = args
                .get("paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .ok_or_else(|| Error::Usage("paths is required".into()))?;
            let items = batch::collect_inputs(&paths)?;
            let max = args.get("max_files").and_then(Value::as_u64).unwrap_or(20) as usize;
            if items.len() > max {
                return Err(Error::Usage(format!(
                    "{} files matched (max_files = {max}). Confirm with the user, then call again with a larger max_files",
                    items.len()
                )));
            }
            let (client, ropts, fmt) = setup(args, Vec::new())?;
            let cfg_jobs = Config::load()?.jobs.unwrap_or(batch::DEFAULT_JOBS);
            let out_dir = args
                .get("out_dir")
                .and_then(Value::as_str)
                .map(PathBuf::from);
            if let Some(d) = &out_dir {
                std::fs::create_dir_all(d)?;
            }
            let results = batch::run(
                &items,
                cfg_jobs,
                |_| false,
                |p| {
                    let r = batch::read_one(&client, p, &ropts)?;
                    let text = output::render(fmt, &r.body, &p.to_string_lossy());
                    if let Some(d) = &out_dir {
                        let stem = p
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let op = d.join(format!("{stem}.{}", fmt.extension()));
                        std::fs::write(&op, &text)?;
                        return Ok((format!("{} -> {}", p.display(), op.display()), r.cached));
                    }
                    Ok((format!("==> {} <==\n{text}", p.display()), r.cached))
                },
                |_, _| {},
            );
            let mut out = String::new();
            let mut worst = 0;
            for (p, r) in items.iter().zip(&results) {
                match r {
                    Outcome::Done((s, _)) => {
                        out.push_str(s);
                        if !s.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    Outcome::Failed(e) => {
                        worst = worst.max(e.exit_code());
                        out.push_str(&format!("==> {} <==\nERROR: {e}\n", p.display()));
                    }
                    Outcome::Cancelled => out.push_str(&format!(
                        "==> {} <==\nNOT SENT (stopped after an earlier error)\n",
                        p.display()
                    )),
                    Outcome::Skipped => {}
                }
            }
            // 全部失敗したときだけ isError にする(一部が読めたなら、読めた分を返す)
            let all_failed = worst != 0 && results.iter().all(|r| !matches!(r, Outcome::Done(_)));
            if all_failed {
                out.push_str(&format!("(exit code {worst}: {})\n", meaning(worst)));
            }
            Ok((out, all_failed))
        }
        _ => Err(Error::Usage(format!("unknown tool: {name}"))),
    }
}

fn parse_masks(v: Option<&Value>) -> Result<Vec<Rect>, Error> {
    let Some(a) = v.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    a.iter()
        .map(|r| {
            let s = r
                .as_array()
                .map(|n| {
                    n.iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            s.parse::<Rect>().map_err(Error::Usage)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_and_list_tools() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "yasumaro");
        let r = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["ocr_image", "ocr_files", "usage"]);
    }

    #[test]
    fn notifications_get_no_reply_and_unknown_methods_error() {
        assert!(
            handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none()
        );
        let r = handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn masks_parse() {
        assert_eq!(
            parse_masks(Some(&json!([[1, 2, 3, 4]]))).unwrap(),
            vec![Rect {
                x0: 1,
                y0: 2,
                x1: 3,
                y1: 4
            }]
        );
        assert!(parse_masks(Some(&json!([[1, 2]]))).is_err());
    }
}
