//! モックのサーバーに当てる結合試験(クライアント・送り直し・キャッシュ)。

mod common;

use std::sync::Mutex;
use std::time::Duration;

use common::{Mock, Reply, ok_lines, png};
use hieda::batch::{ReadOptions, read_bytes};
use hieda::cache::Cache;
use hieda::{Client, Error, OcrOptions};
use serde_json::json;

// 待った時間を記録する(試験では本当には待たない)。試験ごとに別の記録を使うため、試験の名前で分ける
static SLEPT: Mutex<Vec<(String, Duration)>> = Mutex::new(Vec::new());

fn record(d: Duration) {
    let name = std::thread::current().name().unwrap_or("").to_string();
    SLEPT.lock().unwrap().push((name, d));
}

fn slept() -> Vec<Duration> {
    let name = std::thread::current().name().unwrap_or("").to_string();
    SLEPT
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| *n == name)
        .map(|(_, d)| *d)
        .collect()
}

fn client(m: &Mock) -> Client {
    Client::new(&m.url, "hieda_live_test").with_sleeper(record)
}

#[test]
fn ocr_sends_key_type_retain_and_layout() {
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()).with("x-hieda-retained", "false"));
    let img = png(32, 16, 200);
    let o = client(&m)
        .ocr(
            &img,
            "image/png",
            &OcrOptions {
                layout: true,
                retain: Some(false),
            },
        )
        .unwrap();
    let s = m.last();
    assert_eq!(s.method, "POST");
    assert_eq!(s.url, "/v1/ocr?format=lines&layout=true");
    assert_eq!(s.header("authorization"), Some("Bearer hieda_live_test"));
    assert_eq!(s.header("content-type"), Some("image/png"));
    assert_eq!(s.header("x-hieda-retain"), Some("false"));
    assert!(s.header("user-agent").unwrap().starts_with("hieda-rs/"));
    assert_eq!(s.body, img);
    assert_eq!(o.request_id.as_deref(), Some("req-test"));
    assert_eq!(o.retained, Some(false));
    assert_eq!(o.credits(), Some(1));
}

#[test]
fn retain_header_is_omitted_by_default() {
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap();
    assert_eq!(m.last().header("x-hieda-retain"), None);
    assert_eq!(m.last().url, "/v1/ocr?format=lines");
}

#[test]
fn retained_falls_back_to_the_old_response_header() {
    // 改名前のサーバーは x-jpo-retained しか返さない
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()).with("x-jpo-retained", "true"));
    let o = client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap();
    assert_eq!(o.retained, Some(true));
}

#[test]
fn rate_limited_follows_retry_after() {
    let m = Mock::start(|n, _| {
        if n < 2 {
            Reply::json(
                429,
                json!({"error": {"code": "rate_limited", "message": "1 分あたり 10 回まで"}}),
            )
            .with("Retry-After", "7")
        } else {
            Reply::json(200, ok_lines())
        }
    });
    client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap();
    assert_eq!(m.count(), 3);
    assert_eq!(
        slept(),
        vec![Duration::from_secs(8), Duration::from_secs(8)]
    );
}

#[test]
fn too_many_concurrent_is_retried_after_retry_after() {
    // サーバーはアカウントごとに同時 2 件まで。超えると 429 too_many_concurrent と Retry-After: 5
    let m = Mock::start(|n, _| {
        if n == 0 {
            Reply::json(
                429,
                json!({"error": {"code": "too_many_concurrent", "message": "同時に 2 枚まで"}}),
            )
            .with("Retry-After", "5")
        } else {
            Reply::json(200, ok_lines())
        }
    });
    client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap();
    assert_eq!(m.count(), 2);
    assert_eq!(slept(), vec![Duration::from_secs(6)]);
}

#[test]
fn quota_exceeded_is_not_retried() {
    let m = Mock::start(|_, _| {
        Reply::json(
            429,
            json!({"error": {"code": "quota_exceeded", "message": "上限"}}),
        )
    });
    let e = client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap_err();
    assert_eq!(m.count(), 1);
    assert_eq!(e.code, "quota_exceeded");
    assert_eq!(e.exit_code(), 4);
    assert_eq!(e.request_id.as_deref(), Some("req-test"));
}

#[test]
fn server_errors_are_retried_a_few_times() {
    let m = Mock::start(|n, _| {
        if n < 2 {
            Reply::json(
                504,
                json!({"error": {"code": "inference_timeout", "message": "80 秒"}}),
            )
        } else {
            Reply::json(200, ok_lines())
        }
    });
    client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap();
    assert_eq!(m.count(), 3);
    assert_eq!(
        slept(),
        vec![Duration::from_secs(2), Duration::from_secs(4)]
    );

    let m = Mock::start(|_, _| {
        Reply::json(
            502,
            json!({"error": {"code": "inference_failed", "message": "x"}}),
        )
    });
    let e = client(&m)
        .ocr(&png(8, 8, 0), "image/png", &OcrOptions::default())
        .unwrap_err();
    assert_eq!(m.count(), 3, "最初の 1 回 + 送り直し 2 回");
    assert_eq!(e.exit_code(), 5);
}

#[test]
fn gateway_errors_map_to_exit_3() {
    let m = Mock::start(|_, _| {
        Reply::json(
            403,
            json!({"message": "Forbidden", "error": {"code": "invalid_key", "message": "API キーが正しくありません"}}),
        )
    });
    let e = client(&m).usage().unwrap_err();
    assert_eq!(
        (e.status, e.code.as_str(), e.exit_code()),
        (403, "invalid_key", 3)
    );
    assert_eq!(m.count(), 1);
}

#[test]
fn unreachable_server_is_a_connect_error() {
    // 何も聞いていない番号(すぐ閉じたサーバーの番号)
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let c = Client::new(&format!("http://127.0.0.1:{port}"), "hieda_live_x").with_sleeper(record);
    let e = c.usage().unwrap_err();
    assert_eq!(e.code, "connect");
    assert_eq!(e.exit_code(), 5);
    assert_eq!(slept().len(), 2, "つなげなかったものは 2 回送り直す");
}

#[test]
fn usage_parses() {
    let m = Mock::start(|_, _| {
        Reply::json(
            200,
            json!({"free_remaining": 97, "prepaid_remaining": 0, "metered_this_month": 0}),
        )
    });
    let u = client(&m).usage().unwrap();
    assert_eq!(u.free_remaining, 97);
    assert_eq!(m.last().url, "/v1/usage");
    assert_eq!(m.last().method, "GET");
}

#[test]
fn cache_avoids_paying_twice() {
    let m = Mock::start(|_, _| Reply::json(200, ok_lines()));
    let d = tempfile::tempdir().unwrap();
    let opts = ReadOptions {
        cache: Some(Cache::new(d.path())),
        ..Default::default()
    };
    let img = png(64, 64, 128);
    let a = read_bytes(&client(&m), &img, &opts).unwrap();
    let b = read_bytes(&client(&m), &img, &opts).unwrap();
    assert!(!a.cached && b.cached);
    assert_eq!(m.count(), 1);
    assert_eq!(a.body, b.body);
    // 違う画像は送る
    read_bytes(&client(&m), &png(64, 64, 129), &opts).unwrap();
    assert_eq!(m.count(), 2);
    // キャッシュを使わなければ送る
    read_bytes(&client(&m), &img, &ReadOptions::default()).unwrap();
    assert_eq!(m.count(), 3);
}

#[test]
fn errors_are_not_cached() {
    let m = Mock::start(|n, _| {
        if n == 0 {
            Reply::json(
                502,
                json!({"error": {"code": "inference_failed", "message": "x"}}),
            )
        } else {
            Reply::json(200, ok_lines())
        }
    });
    let d = tempfile::tempdir().unwrap();
    let mut c = client(&m);
    c.retry.max_server_retries = 0;
    let opts = ReadOptions {
        cache: Some(Cache::new(d.path())),
        ..Default::default()
    };
    let img = png(16, 16, 1);
    assert!(matches!(read_bytes(&c, &img, &opts), Err(Error::Api(_))));
    assert!(!read_bytes(&c, &img, &opts).unwrap().cached);
    assert_eq!(m.count(), 2);
}

#[test]
fn shrunk_images_get_positions_in_original_pixels() {
    // 送った画像(長い辺 160)の座標で返ってくる → 元の画像(320)の座標に直る
    let m = Mock::start(|_, _| {
        Reply::json(
            200,
            json!({"lines": [{"text": "a", "bbox": [10, 20, 30, 40], "confidence": 0.9, "vertical": false}], "width": 160, "height": 80, "model": "m", "usage": {"credits": 1, "free": 1, "prepaid": 0, "metered": 0}}),
        )
    });
    let mut opts = ReadOptions::default();
    opts.prepare.max_side = Some(160);
    let r = read_bytes(&client(&m), &png(320, 160, 9), &opts).unwrap();
    assert!(r.reencoded);
    assert_eq!(r.body["lines"][0]["bbox"], json!([20.0, 40.0, 60.0, 80.0]));
    assert_eq!(r.body["width"], 320);
}
