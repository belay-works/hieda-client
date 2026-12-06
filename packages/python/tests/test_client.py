"""モックのサーバー(http.server)に当てる試験。標準のライブラリだけ"""
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

from hieda import Client, HiedaError

PNG = b"\x89PNG\r\n\x1a\n" + b"\0" * 32
LINES = {"lines": [{"text": "買い物メモ", "bbox": [1, 2, 3, 4], "confidence": 0.9, "vertical": False}], "width": 10, "height": 10,
         "model": "m", "usage": {"credits": 1, "free": 1, "prepaid": 0, "metered": 0}}


class Mock:
    def __init__(self, replies):
        self.replies, self.seen = list(replies), []
        mock = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _do(self):
                n = int(self.headers.get("content-length") or 0)
                mock.seen.append({"method": self.command, "path": self.path, "headers": dict(self.headers), "body": self.rfile.read(n)})
                status, body, extra = mock.replies.pop(0) if len(mock.replies) > 1 else mock.replies[0]
                b = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.send_header("x-request-id", "req-py")
                for k, v in extra.items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(b)

            do_GET = do_POST = _do

        self.server = HTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def close(self):
        self.server.shutdown()


class ClientTest(unittest.TestCase):
    def client(self, m, **kw):
        self.slept = []
        return Client("hieda_live_test", m.url, sleep=self.slept.append, **kw)

    def test_ocr_sends_headers_and_query(self):
        m = Mock([(200, LINES, {})])
        r = self.client(m).ocr(PNG, format="lines", layout=True, retain=False)
        s = m.seen[0]
        self.assertEqual(s["path"], "/v1/ocr?format=lines&layout=true")
        self.assertEqual(s["headers"]["Authorization"], "Bearer hieda_live_test")
        self.assertEqual(s["headers"]["Content-Type"], "image/png")
        self.assertEqual(s["headers"]["X-Hieda-Retain"], "false")
        self.assertEqual(s["body"], PNG)
        self.assertEqual(r["lines"][0]["text"], "買い物メモ")
        m.close()

    def test_rate_limited_waits(self):
        m = Mock([(429, {"error": {"code": "rate_limited", "message": "x"}}, {"Retry-After": "3"}), (200, LINES, {})])
        self.client(m).ocr(PNG)
        self.assertEqual(self.slept, [4])
        self.assertEqual(len(m.seen), 2)
        m.close()

    def test_too_many_concurrent_waits(self):
        # サーバーはアカウントごとに同時 2 件まで。超えると 429 too_many_concurrent と Retry-After: 5
        m = Mock([(429, {"error": {"code": "too_many_concurrent", "message": "x"}}, {"Retry-After": "5"}), (200, LINES, {})])
        r = self.client(m).ocr(PNG, format="lines")
        self.assertEqual(r["lines"][0]["text"], "買い物メモ")
        self.assertEqual(self.slept, [6])
        self.assertEqual(len(m.seen), 2)
        m.close()

    def test_retained_flag(self):
        for extra, want in (({"x-hieda-retained": "true"}, True), ({"x-hieda-retained": "false"}, False),
                            ({"x-jpo-retained": "true"}, True), ({}, None)):
            m = Mock([(200, LINES, extra)])
            self.assertIs(self.client(m).ocr(PNG, format="lines")["retained"], want, extra)
            m.close()

    def test_quota_is_not_retried(self):
        m = Mock([(429, {"error": {"code": "quota_exceeded", "message": "上限"}}, {})])
        with self.assertRaises(HiedaError) as c:
            self.client(m).ocr(PNG)
        self.assertEqual((c.exception.code, c.exception.exit_code, c.exception.request_id), ("quota_exceeded", 4, "req-py"))
        self.assertEqual(len(m.seen), 1)
        m.close()

    def test_server_errors_retry_twice(self):
        m = Mock([(504, {"error": {"code": "inference_timeout", "message": "x"}}, {})])
        with self.assertRaises(HiedaError) as c:
            self.client(m).ocr(PNG)
        self.assertEqual(c.exception.exit_code, 5)
        self.assertEqual(len(m.seen), 3)
        self.assertEqual(self.slept, [2, 4])
        m.close()

    def test_gateway_error(self):
        m = Mock([(403, {"message": "Forbidden", "error": {"code": "invalid_key", "message": "違う"}}, {})])
        with self.assertRaises(HiedaError) as c:
            self.client(m).usage()
        self.assertEqual((c.exception.status, c.exception.code, c.exception.exit_code), (403, "invalid_key", 3))
        m.close()

    def test_usage(self):
        m = Mock([(200, {"free_remaining": 9, "prepaid_remaining": 0, "metered_this_month": 0}, {})])
        self.assertEqual(self.client(m).usage()["free_remaining"], 9)
        self.assertEqual(m.seen[0]["method"], "GET")
        m.close()

    def test_local_checks(self):
        m = Mock([(200, LINES, {})])
        c = self.client(m)
        with self.assertRaises(HiedaError) as e:
            c.ocr(b"GIF89a....")
        self.assertEqual(e.exception.exit_code, 2)
        with self.assertRaises(HiedaError):
            c.ocr(PNG + b"\0" * (4 * 1024 * 1024))
        self.assertEqual(m.seen, [])
        self.assertNotIn("hieda_live", repr(c))
        m.close()


if __name__ == "__main__":
    unittest.main()
