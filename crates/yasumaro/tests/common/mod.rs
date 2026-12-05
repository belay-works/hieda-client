//! 試験用のモックのサーバー(tiny_http)。受けた要求を記録し、`reply` が返す応答を返す。
#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Reply {
    pub fn json(status: u16, body: serde_json::Value) -> Reply {
        Reply {
            status,
            headers: vec![("x-request-id", "req-test".into())],
            body: body.to_string(),
        }
    }
    pub fn with(mut self, k: &'static str, v: &str) -> Reply {
        self.headers.push((k, v.into()));
        self
    }
}

pub struct Mock {
    pub url: String,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

impl Mock {
    /// `reply(n, &要求)` の n は 0 からの通し番号
    pub fn start<F>(reply: F) -> Mock
    where
        F: Fn(usize, &Seen) -> Reply + Send + 'static,
    {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = Vec::new();
                req.as_reader().read_to_end(&mut body).unwrap();
                let s = Seen {
                    method: req.method().to_string(),
                    url: req.url().to_string(),
                    headers: req
                        .headers()
                        .iter()
                        .map(|h| (h.field.to_string(), h.value.to_string()))
                        .collect(),
                    body,
                };
                let n = {
                    let mut g = s2.lock().unwrap();
                    g.push(s.clone());
                    g.len() - 1
                };
                let r = reply(n, &s);
                let mut resp = tiny_http::Response::from_string(r.body).with_status_code(r.status);
                resp.add_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                for (k, v) in r.headers {
                    resp.add_header(tiny_http::Header::from_bytes(k, v.as_bytes()).unwrap());
                }
                let _ = req.respond(resp);
            }
        });
        Mock {
            url: format!("http://127.0.0.1:{port}"),
            seen,
        }
    }

    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn last(&self) -> Seen {
        self.seen.lock().unwrap().last().cloned().unwrap()
    }
}

/// 2 行を読めたときの応答
pub fn ok_lines() -> serde_json::Value {
    serde_json::json!({
        "lines": [
            {"text": "買い物メモ", "bbox": [10, 10, 200, 40], "confidence": 0.98, "vertical": false},
            {"text": "牛乳 2本", "bbox": [10, 50, 180, 80], "confidence": 0.75, "vertical": false}
        ],
        "width": 320, "height": 240, "model": "model-test",
        "usage": {"credits": 1, "free": 1, "prepaid": 0, "metered": 0}
    })
}

/// 小さな PNG
pub fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb([shade, shade, shade]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}
