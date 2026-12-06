"""Hieda(日本語 OCR の API)の薄いクライアント。標準のライブラリだけで動く。

    from hieda import Client
    c = Client()                       # キーは HIEDA_API_KEY、接続先は HIEDA_BASE_URL(既定 https://hieda.belayworks.dev)
    r = c.ocr("page.jpg")              # format="text" → r["text"]。r["retained"] はサーバーが保持したか(True/False/None)
    r = c.ocr(b"...", format="lines", layout=True, retain=False)
    c.usage()                          # {"free_remaining": ..., "prepaid_remaining": ..., "metered_this_month": ...}

送り直し: 429 rate_limited(1 分あたりの回数)と too_many_concurrent(アカウントごとの同時の数。サーバーは同時 2 件まで)は
Retry-After の秒数(+1。無ければ 5 秒)だけ待って、合わせて max_retries 回まで。502・504 などの 5xx は 2・4 秒待って 2 回まで
(推論の失敗・時間切れは課金されない)。送ったあとの通信の誤りは送り直さない(サーバーが読み終えて課金していることがあるため)。
画像は 4 MB まで。縮める・メタデータを消すなどの下ごしらえはしない(CLI の hieda はする)。
"""
from __future__ import annotations

import json
import os
import socket
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Callable, Dict, Optional, Tuple, Union

__all__ = ["Client", "HiedaError", "DEFAULT_BASE_URL", "MAX_IMAGE_BYTES"]
__version__ = "0.1.0"

DEFAULT_BASE_URL = "https://hieda.belayworks.dev"
MAX_IMAGE_BYTES = 4 * 1024 * 1024
# Retry-After を待って送り直す 429。rate_limited はキーの 1 分あたりの回数、too_many_concurrent はアカウントの同時の数
_WAIT_AND_RETRY = ("rate_limited", "too_many_concurrent")


class HiedaError(Exception):
    """API の誤り。status は HTTP の状態(通信の誤りは 0)、code は error.code"""

    def __init__(self, status: int, code: str, message: str, request_id: Optional[str] = None, retry_after: Optional[int] = None):
        super().__init__(f"{status} {code}: {message}" + (f" (x-request-id: {request_id})" if request_id else ""))
        self.status, self.code, self.message, self.request_id, self.retry_after = status, code, message, request_id, retry_after

    @property
    def exit_code(self) -> int:
        """CLI と同じ終わりの番号(2 = 画像・引数 / 3 = キー / 4 = 払えない・上限 / 5 = 推論・通信)"""
        if self.status in (400, 413, 415):
            return 2
        if self.status in (401, 403):
            return 3
        if self.status == 402 or (self.status == 429 and self.code == "quota_exceeded") or (self.status == 503 and self.code.startswith("beta_")):
            return 4
        return 5


def _sniff(b: bytes) -> Optional[str]:
    if b.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if b.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if len(b) >= 12 and b[:4] == b"RIFF" and b[8:12] == b"WEBP":
        return "image/webp"
    return None


class Client:
    def __init__(
        self,
        api_key: Optional[str] = None,
        base_url: Optional[str] = None,
        timeout: float = 100.0,
        max_retries: int = 5,
        max_server_retries: int = 2,
        sleep: Callable[[float], None] = time.sleep,
    ):
        self.api_key = (api_key or os.environ.get("HIEDA_API_KEY", "")).strip()
        if not self.api_key:
            raise HiedaError(401, "missing_key", "API キーが無い(api_key か環境変数 HIEDA_API_KEY)")
        self.base_url = (base_url or os.environ.get("HIEDA_BASE_URL") or DEFAULT_BASE_URL).rstrip("/")
        # 推論は 80 秒で打ち切られる(504)。API は呼ぶ側の timeout を 90 秒以上にと言っている
        self.timeout = timeout
        self.max_retries = max_retries
        self.max_server_retries = max_server_retries
        self._sleep = sleep

    def __repr__(self) -> str:  # キーは出さない
        return f"Client(base_url={self.base_url!r})"

    def ocr(
        self,
        image: Union[bytes, str, Path],
        format: str = "text",
        layout: bool = False,
        retain: Optional[bool] = None,
        content_type: Optional[str] = None,
    ) -> Dict[str, Any]:
        """画像 1 枚を読む。format は "text" か "lines"。retain=False で X-Hieda-Retain: false

        戻り値は応答の JSON に "retained" を足したもの。応答のヘッダー x-hieda-retained(無ければ旧名 x-jpo-retained)が
        "true" なら True、ほかの値なら False、ヘッダーが無ければ None
        """
        data = image if isinstance(image, (bytes, bytearray)) else Path(image).read_bytes()
        ctype = content_type or _sniff(bytes(data[:16]))
        if ctype is None:
            raise HiedaError(415, "unsupported_image", "PNG・JPEG・WebP だけを読める")
        if len(data) > MAX_IMAGE_BYTES:
            raise HiedaError(413, "too_large", f"{len(data) / 1048576:.1f} MB。API は 4 MB まで(先に縮める)")
        if format not in ("text", "lines"):
            raise HiedaError(400, "invalid_parameter", "format は text か lines")
        headers = {"Content-Type": ctype}
        if retain is not None:
            headers["X-Hieda-Retain"] = "true" if retain else "false"
        q = f"?format={format}" + ("&layout=true" if layout else "")
        body, h = self._send("POST", "/v1/ocr" + q, bytes(data), headers)
        flag = h.get("x-hieda-retained") or h.get("x-jpo-retained")
        body["retained"] = None if flag is None else flag.strip() == "true"
        return body

    def usage(self) -> Dict[str, int]:
        """クレジットの残り"""
        return self._send("GET", "/v1/usage", None, {})[0]

    def _send(self, method: str, path: str, body: Optional[bytes], headers: Dict[str, str]) -> Tuple[Any, Any]:
        """(応答の JSON, 応答のヘッダー) を返す"""
        h = {"Authorization": f"Bearer {self.api_key}", "User-Agent": f"hieda-py/{__version__}", **headers}
        rate_tries = server_tries = 0
        while True:
            req = urllib.request.Request(self.base_url + path, data=body, headers=h, method=method)
            try:
                with urllib.request.urlopen(req, timeout=self.timeout) as r:
                    return json.loads(r.read()), r.headers
            except urllib.error.HTTPError as e:
                err = _error(e)
                if err.status == 429 and err.code in _WAIT_AND_RETRY and rate_tries < self.max_retries:
                    wait = (err.retry_after if err.retry_after is not None else 4) + 1
                    if wait <= 120:
                        rate_tries += 1
                        self._sleep(wait)
                        continue
                if 500 <= err.status <= 599 and not err.code.startswith("beta_") and server_tries < self.max_server_retries:
                    self._sleep(2 * 2 ** server_tries)
                    server_tries += 1
                    continue
                raise err from None
            except urllib.error.URLError as e:
                # つなげなかった(名前が引けない・断られた)ものだけ送り直す
                if isinstance(e.reason, (ConnectionRefusedError, socket.gaierror)) and server_tries < self.max_server_retries:
                    self._sleep(2 * 2 ** server_tries)
                    server_tries += 1
                    continue
                raise HiedaError(0, "network", str(e.reason)) from None
            except (TimeoutError, ConnectionError) as e:
                raise HiedaError(0, "network", str(e)) from None


def _error(e: urllib.error.HTTPError) -> HiedaError:
    rid = e.headers.get("x-request-id")
    ra = e.headers.get("Retry-After")
    try:
        j = json.loads(e.read())
    except Exception:  # noqa: BLE001  本文が JSON でないときは状態だけで返す
        j = {}
    finally:
        e.close()
    err = j.get("error") or {}
    code = err.get("code") or j.get("message") or "error"
    msg = err.get("message") or j.get("message") or ""
    return HiedaError(e.code, code, msg, rid, int(ra) if ra and ra.strip().isdigit() else None)
