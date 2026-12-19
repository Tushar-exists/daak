"""Webhook signature verification (Standard Webhooks), matching Daak's signer.

Signed content is "{webhook-id}.{webhook-timestamp}.{raw body}", HMAC-SHA256 keyed with the base64-decoded
part of the `whsec_...` secret. `webhook-signature` holds one or more space-separated "v1,<base64>" entries
(two for 24 hours after a secret rotation).
"""

from __future__ import annotations

import base64
import binascii
import hashlib
import hmac
import json
import time
from typing import Any, Dict, Mapping, Optional, Union

__all__ = ["verify", "sign", "WebhookVerificationError"]


class WebhookVerificationError(Exception):
    """The payload is not a genuine, fresh Daak webhook."""


def _key(secret: str) -> bytes:
    raw = secret[len("whsec_"):] if secret.startswith("whsec_") else secret
    try:
        return base64.b64decode(raw, validate=True)
    except (binascii.Error, ValueError):
        raise WebhookVerificationError("secret is not a valid whsec_ secret") from None


def sign(secret: str, msg_id: str, timestamp: int, payload: Union[bytes, str]) -> str:
    """The `v1,<base64>` signature Daak sends for this id, timestamp and body (useful in tests)."""
    body = payload.encode("utf-8") if isinstance(payload, str) else payload
    mac = hmac.new(_key(secret), f"{msg_id}.{timestamp}.".encode("utf-8") + body, hashlib.sha256)
    return "v1," + base64.b64encode(mac.digest()).decode("ascii")


def verify(payload: Union[bytes, str], headers: Mapping[str, str], secret: str, tolerance: int = 300, now: Optional[float] = None) -> Dict[str, Any]:
    """Checks the signature and timestamp, then returns the parsed event.

    payload: the raw request body exactly as received (do not re-serialize parsed JSON).
    headers: the request headers (any case).
    tolerance: allowed clock difference in seconds, both directions.
    Raises WebhookVerificationError on any mismatch.
    """
    h = {k.lower(): v for k, v in headers.items()}
    msg_id, ts, sigs = h.get("webhook-id"), h.get("webhook-timestamp"), h.get("webhook-signature")
    if not msg_id or not ts or not sigs:
        raise WebhookVerificationError("missing webhook-id, webhook-timestamp or webhook-signature header")
    if not (ts.isascii() and ts.isdigit()):
        raise WebhookVerificationError("invalid webhook-timestamp")
    ts_int = int(ts)
    current = time.time() if now is None else now
    if abs(current - ts_int) > tolerance:
        raise WebhookVerificationError("webhook-timestamp outside the tolerance window")
    body = payload.encode("utf-8") if isinstance(payload, str) else bytes(payload)
    expected = sign(secret, msg_id, ts_int, body).split(",", 1)[1].encode("ascii")
    for entry in sigs.split(" "):
        version, _, sig = entry.partition(",")
        if version == "v1" and hmac.compare_digest(sig.encode("ascii", "replace"), expected):
            try:
                return json.loads(body)
            except ValueError:
                raise WebhookVerificationError("payload is not JSON") from None
    raise WebhookVerificationError("no matching signature")
