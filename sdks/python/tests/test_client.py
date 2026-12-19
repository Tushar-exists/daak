import json
import threading
import unittest
import uuid
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock

import smtpiq
from smtpiq import _client


class Mock:
    """A local HTTP server answering from a queue of (status, body, headers) and recording every request."""

    def __init__(self):
        self.responses = []
        self.requests = []
        mock_ = self

        class Handler(BaseHTTPRequestHandler):
            def _handle(self):
                n = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(n) if n else b""
                mock_.requests.append({
                    "method": self.command,
                    "path": self.path,
                    "headers": {k.lower(): v for k, v in self.headers.items()},
                    "body": json.loads(raw) if raw else None,
                })
                status, body, headers = mock_.responses.pop(0) if mock_.responses else (200, {}, {})
                data = body if isinstance(body, bytes) else (b"" if body is None else json.dumps(body).encode())
                self.send_response(status)
                ctype = "text/plain" if isinstance(body, bytes) else "application/json"
                if data:
                    self.send_header("Content-Type", ctype)
                for k, v in headers.items():
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = _handle

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def reply(self, status, body=None, headers=None):
        self.responses.append((status, body, headers or {}))

    def close(self):
        self.server.shutdown()
        self.server.server_close()


SEND_OK = {
    "id": "0193c4a2-0000-7000-8000-000000000001", "state": "queued", "lane": "bulk", "detail": None,
    "messages": [{"id": "0193c4a2-0000-7000-8000-000000000001", "to": "ann@example.net", "state": "queued", "detail": None}],
}


class ClientTest(unittest.TestCase):
    def setUp(self):
        self.mock = Mock()
        self.sleeps = []
        patcher = mock.patch.object(_client.time, "sleep", side_effect=self.sleeps.append)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.addCleanup(self.mock.close)
        self.client = smtpiq.Client(api_key="sq_test", base_url=self.mock.url + "/", max_retries=2)

    def test_send_request_shape(self):
        self.mock.reply(202, SEND_OK)
        at = datetime(2026, 12, 20, 9, 30, tzinfo=timezone.utc)
        resp = self.client.messages.send({
            "from": "Acme <hi@example.com>", "to": "ann@example.net", "subject": "Hi {{name}}",
            "text": "Hello", "vars": {"name": "Ann"}, "send_at": at, "metadata": {"order": "42"},
        })
        self.assertEqual(resp["state"], "queued")
        r = self.mock.requests[0]
        self.assertEqual((r["method"], r["path"]), ("POST", "/v1/messages"))
        self.assertEqual(r["headers"]["authorization"], "Bearer sq_test")
        self.assertEqual(r["headers"]["content-type"], "application/json")
        uuid.UUID(r["headers"]["idempotency-key"])  # generated when not given
        self.assertEqual(r["body"]["from"], "Acme <hi@example.com>")
        self.assertEqual(r["body"]["send_at"], "2026-12-20T09:30:00+00:00")

    def test_explicit_idempotency_key(self):
        self.mock.reply(200, SEND_OK)
        self.client.messages.send({"from": "a@example.com", "to": "b@example.net", "subject": "S", "text": "t"}, idempotency_key="order-42")
        self.assertEqual(self.mock.requests[0]["headers"]["idempotency-key"], "order-42")

    def test_send_retries_with_the_same_key(self):
        self.mock.reply(503, {"error": "internal error"})
        self.mock.reply(500, b"oops")
        self.mock.reply(202, SEND_OK)
        self.client.messages.send({"from": "a@example.com", "to": "b@example.net", "subject": "S", "text": "t"})
        keys = [r["headers"]["idempotency-key"] for r in self.mock.requests]
        self.assertEqual(len(keys), 3)
        self.assertEqual(len(set(keys)), 1, "every retry carries the same Idempotency-Key")
        self.assertEqual(len(self.sleeps), 2)
        self.assertTrue(all(0 < s <= 8 for s in self.sleeps))

    def test_batch_and_broadcast_shapes(self):
        self.mock.reply(202, {"data": [{"index": 0, "id": "x", "to": "b@example.net", "state": "queued", "detail": None}]})
        self.client.messages.batch([{"from": "a@example.com", "to": "b@example.net", "subject": "S", "text": "t"}])
        self.mock.reply(202, {"id": "b1", "counts": {"queued": 1}})
        self.client.broadcasts.create({"from": "a@example.com", "subject": "S", "text": "t", "recipients": [{"to": "c@example.net", "vars": {"n": 1}}]})
        b, c = self.mock.requests
        self.assertEqual(b["path"], "/v1/messages/batch")
        self.assertEqual(b["body"]["messages"][0]["to"], "b@example.net")
        self.assertIn("idempotency-key", b["headers"])
        self.assertEqual(c["path"], "/v1/broadcasts")
        self.assertEqual(c["body"]["recipients"][0]["vars"], {"n": 1})
        self.assertIn("idempotency-key", c["headers"])

    def test_rate_limit_retry_after_is_honoured(self):
        self.mock.reply(429, {"error": "rate limit: 50 requests per second"}, {"Retry-After": "2"})
        self.mock.reply(200, {"data": [], "next_before": None})
        self.client.messages.list()
        self.assertEqual(self.sleeps, [2.0])
        self.assertEqual(len(self.mock.requests), 2)

    def test_daily_quota_is_not_retried(self):
        self.mock.reply(429, {"error": "daily quota reached: 1000 of 1000 used today, this request needs 1"})
        with self.assertRaises(smtpiq.RateLimitError) as cm:
            self.client.messages.send({"from": "a@example.com", "to": "b@example.net", "subject": "S", "text": "t"})
        self.assertEqual(cm.exception.status, 429)
        self.assertIsNone(cm.exception.retry_after)
        self.assertIn("daily quota", cm.exception.message)
        self.assertEqual(len(self.mock.requests), 1)

    def test_non_idempotent_post_is_not_retried(self):
        self.mock.reply(500, {"error": "internal error"})
        with self.assertRaises(smtpiq.SmtpIqError) as cm:
            self.client.templates.create(name="welcome", subject="Hi", text="Hello")
        self.assertEqual(cm.exception.status, 500)
        self.assertEqual(len(self.mock.requests), 1)

    def test_retries_exhausted(self):
        for _ in range(3):
            self.mock.reply(502, {"error": "DNS lookup failed, try again: timeout"})
        with self.assertRaises(smtpiq.SmtpIqError) as cm:
            self.client.domains.get("d1")
        self.assertEqual(cm.exception.status, 502)
        self.assertEqual(len(self.mock.requests), 3)

    def test_connection_error(self):
        self.mock.close()
        client = smtpiq.Client(api_key="sq_test", base_url=self.mock.url, max_retries=1, timeout=2)
        with self.assertRaises(smtpiq.APIConnectionError) as cm:
            client.me()
        self.assertIsNone(cm.exception.status)
        self.assertEqual(len(self.sleeps), 1)
        self.mock = Mock()  # so cleanup has something to close
        self.addCleanup(self.mock.close)

    def test_error_mapping(self):
        cases = [
            (401, {"error": "missing or invalid API key"}, smtpiq.AuthenticationError),
            (403, {"error": "account paused; contact support"}, smtpiq.PermissionDeniedError),
            (404, {"error": "template not found"}, smtpiq.NotFoundError),
            (409, {"error": "Idempotency-Key reused with a different request"}, smtpiq.ConflictError),
            (422, {"error": "`subject` is required"}, smtpiq.ValidationError),
            (400, b"Invalid URL: UUID parsing failed", smtpiq.ValidationError),
        ]
        for status, body, cls in cases:
            self.mock.reply(status, body)
            with self.assertRaises(cls) as cm:
                self.client.templates.get("t1")
            self.assertEqual(cm.exception.status, status)
            expected = body["error"] if isinstance(body, dict) else body.decode()
            self.assertEqual(cm.exception.message, expected)
            self.assertIsInstance(cm.exception, smtpiq.SmtpIqError)

    def test_event_cursor_iteration(self):
        ev = lambda i: {"id": i, "message_id": "m", "type": "sent", "to": "a@example.net", "metadata": {}, "smtp_code": 250,
                        "enhanced_code": "2.0.0", "bounce_kind": None, "detail": "250 ok", "at": "2026-12-18T10:00:00Z"}
        self.mock.reply(200, {"data": [ev(11), ev(12)], "next_after": 12})
        self.mock.reply(200, {"data": [ev(13)], "next_after": 13})
        self.mock.reply(200, {"data": [], "next_after": 13})
        got = [e["id"] for e in self.client.iter_events(after=10, limit=2)]
        self.assertEqual(got, [11, 12, 13])
        paths = [r["path"] for r in self.mock.requests]
        self.assertEqual(paths, ["/v1/events?after=10&limit=2", "/v1/events?after=12&limit=2", "/v1/events?after=13&limit=2"])

    def test_query_and_path_encoding(self):
        self.mock.reply(200, {"data": [], "next_before": None})
        self.client.messages.list(state="bounced", since=datetime(2026, 12, 1), to="a+b@example.net", limit=10)
        self.mock.reply(200, {"email": "a+b@example.net", "suppressed": False, "entries": []})
        self.client.suppressions.get("a+b@example.net")
        self.mock.reply(204)
        self.assertIsNone(self.client.suppressions.delete("a+b@example.net"))
        q, g, d = (r["path"] for r in self.mock.requests)
        self.assertEqual(q, "/v1/messages?state=bounced&to=a%2Bb%40example.net&since=2026-12-01T00%3A00%3A00%2B00%3A00&limit=10")
        self.assertEqual(g, "/v1/suppressions/a%2Bb@example.net")
        self.assertEqual(self.mock.requests[2]["method"], "DELETE")

    def test_resource_routes(self):
        calls = [
            (lambda c: c.me(), "GET", "/v1/me", None),
            (lambda c: c.messages.get("m1"), "GET", "/v1/messages/m1", None),
            (lambda c: c.broadcasts.get("b1"), "GET", "/v1/broadcasts/b1", None),
            (lambda c: c.broadcasts.list(limit=5), "GET", "/v1/broadcasts?limit=5", None),
            (lambda c: c.broadcasts.cancel("b1"), "DELETE", "/v1/broadcasts/b1", None),
            (lambda c: c.stats.get(days=7), "GET", "/v1/stats?days=7", None),
            (lambda c: c.templates.list(), "GET", "/v1/templates", None),
            (lambda c: c.templates.update("t1", name="n", subject="s", html="<b>x</b>"), "PUT", "/v1/templates/t1",
             {"name": "n", "subject": "s", "text": None, "html": "<b>x</b>"}),
            (lambda c: c.templates.preview("t1", {"name": "Ann"}), "POST", "/v1/templates/t1/preview", {"vars": {"name": "Ann"}}),
            (lambda c: c.templates.delete("t1"), "DELETE", "/v1/templates/t1", None),
            (lambda c: c.templates.preview_draft(subject="Hi {{n}}", vars={"n": 1}), "POST", "/v1/templates/preview",
             {"subject": "Hi {{n}}", "text": None, "html": None, "vars": {"n": 1}}),
            (lambda c: c.messages.list(q="ann"), "GET", "/v1/messages?q=ann", None),
            (lambda c: c.domains.create("mail.example.com"), "POST", "/v1/domains", {"name": "mail.example.com"}),
            (lambda c: c.domains.list(), "GET", "/v1/domains", None),
            (lambda c: c.domains.verify("d1"), "POST", "/v1/domains/d1/verify", None),
            (lambda c: c.domains.delete("d1"), "DELETE", "/v1/domains/d1", None),
            (lambda c: c.domains.update("d1", tracking_host="links.example.com"), "PATCH", "/v1/domains/d1", {"tracking_host": "links.example.com"}),
            (lambda c: c.domains.update("d1", tracking_host=None), "PATCH", "/v1/domains/d1", {"tracking_host": None}),
            (lambda c: c.api_keys.create(), "POST", "/v1/api-keys", None),
            (lambda c: c.api_keys.list(), "GET", "/v1/api-keys", None),
            (lambda c: c.api_keys.revoke("k1"), "DELETE", "/v1/api-keys/k1", None),
            (lambda c: c.suppressions.add("a@example.net", scope="bulk"), "POST", "/v1/suppressions", {"email": "a@example.net", "scope": "bulk"}),
            (lambda c: c.suppressions.list(limit=2), "GET", "/v1/suppressions?limit=2", None),
            (lambda c: c.webhooks.create("https://hooks.example.com/sq", ["sent"]), "POST", "/v1/webhooks",
             {"url": "https://hooks.example.com/sq", "events": ["sent"]}),
            (lambda c: c.webhooks.list(), "GET", "/v1/webhooks", None),
            (lambda c: c.webhooks.update("w1", enabled=True, events=[]), "PATCH", "/v1/webhooks/w1", {"events": [], "enabled": True}),
            (lambda c: c.webhooks.update("w1", url="https://hooks.example.com/v2"), "PATCH", "/v1/webhooks/w1",
             {"url": "https://hooks.example.com/v2"}),
            (lambda c: c.webhooks.rotate("w1"), "POST", "/v1/webhooks/w1/rotate", None),
            (lambda c: c.webhooks.test("w1"), "POST", "/v1/webhooks/w1/test", None),
            (lambda c: c.webhooks.deliveries("w1"), "GET", "/v1/webhooks/w1/deliveries", None),
            (lambda c: c.webhooks.delete("w1"), "DELETE", "/v1/webhooks/w1", None),
        ]
        for fn, method, path, body in calls:
            self.mock.reply(200, {})
            fn(self.client)
            r = self.mock.requests[-1]
            self.assertEqual((r["method"], r["path"], r["body"]), (method, path, body), path)

    def test_key_from_env_and_repr_hides_it(self):
        with mock.patch.dict("os.environ", {"SMTPIQ_API_KEY": "sq_secret_env", "SMTPIQ_BASE_URL": self.mock.url}):
            c = smtpiq.Client()
        self.assertEqual(c.base_url, self.mock.url)
        self.assertNotIn("sq_secret_env", repr(c))
        with mock.patch.dict("os.environ", {}, clear=True):
            with self.assertRaises(smtpiq.SmtpIqError):
                smtpiq.Client()

    def test_attachment_helper(self):
        a = smtpiq.attachment("logo.png", b"\x89PNG", content_id="logo")
        self.assertEqual(a, {"filename": "logo.png", "content": "iVBORw==", "content_id": "logo"})


if __name__ == "__main__":
    unittest.main()
