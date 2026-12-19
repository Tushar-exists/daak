import base64
import hashlib
import hmac
import json
import unittest

from smtpiq import webhooks
from smtpiq.webhooks import WebhookVerificationError

# Known answer: the Standard Webhooks spec vector, which src/webhooks.rs asserts in `standard_webhooks_signature`.
SPEC_SECRET = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw"
SPEC_ID = "msg_p5jXN8AQM9LWM0D4loKWxJek"
SPEC_TS = 1614265330
SPEC_BODY = b'{"test": 2432232314}'
SPEC_SIG = "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE="

# An SMTP-iq-shaped delivery: id "evt_<event id>", body as the dispatcher serializes it.
SECRET = "whsec_" + base64.b64encode(bytes(range(32))).decode()
BODY = json.dumps({
    "type": "message.bounced", "created_at": "2026-12-18T10:15:00.123456Z",
    "data": {"message_id": "0193c4a2-0000-7000-8000-000000000001", "to": "ann@example.net", "broadcast_id": None,
             "metadata": {"order": "42"}, "smtp_code": 550, "enhanced_status": "5.1.1", "bounce_kind": "bad_mailbox",
             "detail": "550 5.1.1 no such user"},
}, separators=(",", ":")).encode()
TS = 1797000000


def rust_sign(secret: str, msg_id: str, ts: int, body: bytes) -> str:
    """Independent re-implementation of `webhooks::sign` in src/webhooks.rs."""
    key = base64.b64decode(secret.removeprefix("whsec_") if hasattr(str, "removeprefix") else secret[6:])
    mac = hmac.new(key, f"{msg_id}.{ts}.".encode() + body, hashlib.sha256).digest()
    return "v1," + base64.b64encode(mac).decode()


def headers(sig, msg_id="evt_1042", ts=TS):
    return {"Webhook-Id": msg_id, "Webhook-Timestamp": str(ts), "Webhook-Signature": sig}


class VerifyTest(unittest.TestCase):
    def test_spec_known_answer(self):
        self.assertEqual(webhooks.sign(SPEC_SECRET, SPEC_ID, SPEC_TS, SPEC_BODY), SPEC_SIG)
        self.assertEqual(rust_sign(SPEC_SECRET, SPEC_ID, SPEC_TS, SPEC_BODY), SPEC_SIG)
        event = webhooks.verify(SPEC_BODY, headers(SPEC_SIG, SPEC_ID, SPEC_TS), SPEC_SECRET, now=SPEC_TS + 10)
        self.assertEqual(event, {"test": 2432232314})

    def test_smtpiq_delivery(self):
        sig = rust_sign(SECRET, "evt_1042", TS, BODY)
        self.assertEqual(webhooks.sign(SECRET, "evt_1042", TS, BODY), sig)
        event = webhooks.verify(BODY, headers(sig), SECRET, now=TS)
        self.assertEqual(event["type"], "message.bounced")
        self.assertEqual(event["data"]["bounce_kind"], "bad_mailbox")
        # str payloads and lowercase header names work too
        lower = {k.lower(): v for k, v in headers(sig).items()}
        self.assertEqual(webhooks.verify(BODY.decode(), lower, SECRET, now=TS)["type"], "message.bounced")

    def test_dual_signature_after_rotation(self):
        old = "whsec_" + base64.b64encode(b"o" * 32).decode()
        both = f"{rust_sign(SECRET, 'evt_7', TS, BODY)} {rust_sign(old, 'evt_7', TS, BODY)}"
        for secret in (SECRET, old):
            webhooks.verify(BODY, headers(both, "evt_7"), secret, now=TS)
        with self.assertRaises(WebhookVerificationError):
            webhooks.verify(BODY, headers(both, "evt_7"), "whsec_" + base64.b64encode(b"x" * 32).decode(), now=TS)

    def test_rejections(self):
        sig = rust_sign(SECRET, "evt_1042", TS, BODY)
        bad = [
            (BODY + b" ", headers(sig), "tampered body"),
            (BODY, headers(sig, msg_id="evt_1043"), "different id"),
            (BODY, headers(sig.replace("v1,", "v2,")), "unknown version"),
            (BODY, headers(sig, ts=TS + 1), "different timestamp"),
            (BODY, {"webhook-id": "evt_1042", "webhook-timestamp": str(TS)}, "missing signature"),
            (BODY, headers(sig, ts="soon"), "non-numeric timestamp"),
        ]
        for body, hdrs, why in bad:
            with self.assertRaises(WebhookVerificationError, msg=why):
                webhooks.verify(body, hdrs, SECRET, now=TS)

    def test_timestamp_tolerance(self):
        sig = rust_sign(SECRET, "evt_1042", TS, BODY)
        webhooks.verify(BODY, headers(sig), SECRET, now=TS + 300)
        webhooks.verify(BODY, headers(sig), SECRET, now=TS - 300)
        for now in (TS + 301, TS - 301):
            with self.assertRaises(WebhookVerificationError):
                webhooks.verify(BODY, headers(sig), SECRET, now=now)
        webhooks.verify(BODY, headers(sig), SECRET, tolerance=3600, now=TS + 3000)


if __name__ == "__main__":
    unittest.main()
