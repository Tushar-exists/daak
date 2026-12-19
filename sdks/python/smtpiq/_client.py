"""HTTP client for the Daak /v1 API. Standard library only."""

from __future__ import annotations

import base64
import json
import os
import random
import socket
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from datetime import datetime, timezone
from typing import Any, Dict, Iterator, List, Mapping, Optional, Sequence, Union

from ._types import (
    ApiKeyList,
    Attachment,
    Broadcast,
    BroadcastPage,
    BroadcastParams,
    BatchResponse,
    CreatedApiKey,
    CreatedWebhook,
    Domain,
    DomainList,
    Event,
    EventPage,
    Me,
    MessageDetail,
    MessagePage,
    RotatedSecret,
    SendParams,
    SendResponse,
    Stats,
    SuppressionLookup,
    SuppressionPage,
    Template,
    TemplateList,
    TemplatePreview,
    Webhook,
    WebhookDeliveryList,
    WebhookList,
    WebhookTestResult,
)

__all__ = [
    "Client",
    "SmtpIqError",
    "APIConnectionError",
    "AuthenticationError",
    "PermissionDeniedError",
    "ValidationError",
    "NotFoundError",
    "ConflictError",
    "RateLimitError",
    "attachment",
]

VERSION = "0.1.0"
DEFAULT_BASE_URL = "http://127.0.0.1:8080"
# Longest Retry-After we will sleep through; anything longer is raised to the caller.
MAX_RETRY_AFTER = 60.0

TimeLike = Union[str, datetime]


# ---------- errors ----------


class SmtpIqError(Exception):
    """Any error from the API. `status` is the HTTP status (None for connection errors)."""

    def __init__(self, message: str, status: Optional[int] = None, body: Any = None, headers: Optional[Mapping[str, str]] = None):
        super().__init__(message)
        self.message = message
        self.status = status
        self.body = body
        self.headers: Dict[str, str] = dict(headers or {})

    def __repr__(self) -> str:
        return f"{type(self).__name__}(status={self.status!r}, message={self.message!r})"


class APIConnectionError(SmtpIqError):
    """The request never got an HTTP answer (DNS, refused connection, timeout)."""


class AuthenticationError(SmtpIqError):
    """401: missing, malformed or revoked API key."""


class PermissionDeniedError(SmtpIqError):
    """403: the account is paused or still under review."""


class ValidationError(SmtpIqError):
    """400/415/422: the request was rejected as invalid. `message` says what to fix."""


class NotFoundError(SmtpIqError):
    """404: no such resource in this account."""


class ConflictError(SmtpIqError):
    """409: duplicate name/domain, Idempotency-Key reuse with a different body, or a blocked delete."""


class RateLimitError(SmtpIqError):
    """429: request rate limit (has `retry_after`) or daily quota (no `retry_after`; resets at 00:00 UTC)."""

    @property
    def retry_after(self) -> Optional[float]:
        return _retry_after(self.headers)


_BY_STATUS = {
    400: ValidationError,
    401: AuthenticationError,
    403: PermissionDeniedError,
    404: NotFoundError,
    409: ConflictError,
    415: ValidationError,
    422: ValidationError,
    429: RateLimitError,
}


def _retry_after(headers: Mapping[str, str]) -> Optional[float]:
    value = {k.lower(): v for k, v in headers.items()}.get("retry-after")
    try:
        return max(0.0, float(value)) if value is not None else None
    except ValueError:
        return None  # HTTP-date form: Daak never sends it


# ---------- helpers ----------


def attachment(filename: str, data: bytes, content_type: Optional[str] = None, content_id: Optional[str] = None) -> Attachment:
    """Builds an attachment entry from raw bytes. Give `content_id` to reference it inline as `cid:<content_id>`."""
    out: Attachment = {"filename": filename, "content": base64.b64encode(data).decode("ascii")}
    if content_type is not None:
        out["content_type"] = content_type
    if content_id is not None:
        out["content_id"] = content_id
    return out


def _time(v: TimeLike) -> str:
    if isinstance(v, datetime):
        if v.tzinfo is None:
            v = v.replace(tzinfo=timezone.utc)  # naive datetimes are taken as UTC
        return v.isoformat()
    return v


def _query(params: Mapping[str, Any]) -> str:
    clean = {k: (_time(v) if isinstance(v, datetime) else v) for k, v in params.items() if v is not None}
    return ("?" + urllib.parse.urlencode(clean)) if clean else ""


def _seg(value: str) -> str:
    return urllib.parse.quote(str(value), safe="@")


def _jsonable(params: Mapping[str, Any]) -> Dict[str, Any]:
    out = dict(params)
    if isinstance(out.get("send_at"), datetime):
        out["send_at"] = _time(out["send_at"])
    return out


# ---------- client ----------


class Client:
    """Daak API client.

    api_key: an `sq_...` key (default: $SMTPIQ_API_KEY).
    base_url: the server (default: $SMTPIQ_BASE_URL, else http://127.0.0.1:8080).
    timeout: seconds per HTTP attempt.
    max_retries: extra attempts on 429 with Retry-After, 5xx and connection errors (only for requests that are
        safe to repeat: reads, deletes, and sends, which always carry an Idempotency-Key).
    """

    def __init__(self, api_key: Optional[str] = None, base_url: Optional[str] = None, timeout: float = 30.0, max_retries: int = 2):
        key = api_key or os.environ.get("SMTPIQ_API_KEY")
        if not key:
            raise SmtpIqError("no API key: pass api_key or set SMTPIQ_API_KEY")
        self.api_key = key
        self.base_url = (base_url or os.environ.get("SMTPIQ_BASE_URL") or DEFAULT_BASE_URL).rstrip("/")
        self.timeout = timeout
        self.max_retries = max(0, max_retries)
        self.messages = Messages(self)
        self.broadcasts = Broadcasts(self)
        self.events = Events(self)
        self.stats = StatsResource(self)
        self.templates = Templates(self)
        self.domains = Domains(self)
        self.api_keys = ApiKeys(self)
        self.suppressions = Suppressions(self)
        self.webhooks = Webhooks(self)

    def __repr__(self) -> str:
        return f"Client(base_url={self.base_url!r})"  # never show the key

    def me(self) -> Me:
        """GET /v1/me: the account this key belongs to, with today's event counts."""
        return self.request("GET", "/v1/me")

    def iter_events(self, after: Optional[int] = None, type: Optional[str] = None, limit: Optional[int] = None) -> Iterator[Event]:
        """Same as `client.events.iter(...)`."""
        return self.events.iter(after=after, type=type, limit=limit)

    # ---- transport ----

    def request(
        self,
        method: str,
        path: str,
        body: Any = None,
        *,
        idempotency_key: Optional[str] = None,
        retry: Optional[bool] = None,
    ) -> Any:
        """Sends one API call with retries; returns the decoded JSON (None for 204)."""
        if retry is None:
            retry = method in ("GET", "PUT", "DELETE") or idempotency_key is not None
        headers = {
            "Authorization": f"Bearer {self.api_key}",
            "Accept": "application/json",
            "User-Agent": f"smtpiq-python/{VERSION}",
        }
        data = None
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"
        if idempotency_key is not None:
            headers["Idempotency-Key"] = idempotency_key
        attempt = 0
        while True:
            try:
                return self._once(method, path, data, headers)
            except SmtpIqError as e:
                wait = self._retry_delay(e, attempt) if retry and attempt < self.max_retries else None
                if wait is None:
                    raise
                time.sleep(wait)
                attempt += 1

    @staticmethod
    def _retry_delay(e: SmtpIqError, attempt: int) -> Optional[float]:
        backoff = min(8.0, 0.5 * 2**attempt) * random.uniform(0.75, 1.0)
        if isinstance(e, APIConnectionError) or (e.status is not None and e.status >= 500):
            return backoff
        if isinstance(e, RateLimitError):
            # Daily quota 429s carry no Retry-After: retrying would not help until 00:00 UTC.
            ra = e.retry_after
            return ra if ra is not None and ra <= MAX_RETRY_AFTER else None
        return None

    def _once(self, method: str, path: str, data: Optional[bytes], headers: Dict[str, str]) -> Any:
        req = urllib.request.Request(self.base_url + path, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read()
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            with e:
                raw = e.read()
            hdrs = dict(e.headers.items()) if e.headers else {}
            try:
                parsed = json.loads(raw) if raw else None
            except ValueError:
                parsed = None
            if isinstance(parsed, dict) and isinstance(parsed.get("error"), str):
                msg = parsed["error"]
            else:
                # Daak always answers JSON; a proxy in front of it may not.
                msg = raw.decode("utf-8", "replace").strip() or f"HTTP {e.code}"
            cls = _BY_STATUS.get(e.code, SmtpIqError)
            raise cls(msg, status=e.code, body=parsed if parsed is not None else raw, headers=hdrs) from None
        except (urllib.error.URLError, socket.timeout, ConnectionError, TimeoutError) as e:
            reason = getattr(e, "reason", e)
            raise APIConnectionError(f"connection error: {reason}") from None


class _Resource:
    def __init__(self, client: Client):
        self._c = client


class Messages(_Resource):
    def send(self, params: SendParams, idempotency_key: Optional[str] = None) -> SendResponse:
        """POST /v1/messages: one message to 1-50 recipients across to/cc/bcc. 202 when accepted, 200 on a replay."""
        return self._c.request("POST", "/v1/messages", _jsonable(params), idempotency_key=idempotency_key or str(uuid.uuid4()))

    def batch(self, messages: Sequence[SendParams], idempotency_key: Optional[str] = None) -> BatchResponse:
        """POST /v1/messages/batch: 1-500 different messages, all accepted or none."""
        body = {"messages": [_jsonable(m) for m in messages]}
        return self._c.request("POST", "/v1/messages/batch", body, idempotency_key=idempotency_key or str(uuid.uuid4()))

    def get(self, id: str) -> MessageDetail:
        """GET /v1/messages/{id}: the message and its event trail."""
        return self._c.request("GET", f"/v1/messages/{_seg(id)}")

    def list(
        self,
        *,
        state: Optional[str] = None,
        to: Optional[str] = None,
        q: Optional[str] = None,
        broadcast_id: Optional[str] = None,
        since: Optional[TimeLike] = None,
        until: Optional[TimeLike] = None,
        before: Optional[str] = None,
        limit: Optional[int] = None,
    ) -> MessagePage:
        """GET /v1/messages: newest first. `q` matches part of the recipient. Pass `next_before` as `before` for the next page."""
        qs = _query({"state": state, "to": to, "q": q, "broadcast_id": broadcast_id, "since": since, "until": until, "before": before, "limit": limit})
        return self._c.request("GET", "/v1/messages" + qs)


class Broadcasts(_Resource):
    def create(self, params: BroadcastParams, idempotency_key: Optional[str] = None) -> Broadcast:
        """POST /v1/broadcasts: one content, 1-100,000 recipients with their own vars."""
        return self._c.request("POST", "/v1/broadcasts", _jsonable(params), idempotency_key=idempotency_key or str(uuid.uuid4()))

    def get(self, id: str) -> Broadcast:
        return self._c.request("GET", f"/v1/broadcasts/{_seg(id)}")

    def list(self, *, before: Optional[TimeLike] = None, limit: Optional[int] = None) -> BroadcastPage:
        """GET /v1/broadcasts: newest first; pass `next_before` as `before` for the next page."""
        return self._c.request("GET", "/v1/broadcasts" + _query({"before": before, "limit": limit}))

    def cancel(self, id: str) -> Broadcast:
        """DELETE /v1/broadcasts/{id}: cancels every message not yet handed to a receiving server."""
        return self._c.request("DELETE", f"/v1/broadcasts/{_seg(id)}")


class Events(_Resource):
    def list(self, *, after: Optional[int] = None, type: Optional[str] = None, limit: Optional[int] = None) -> EventPage:
        """GET /v1/events: events with id > `after`, oldest first. Resume from `next_after`."""
        return self._c.request("GET", "/v1/events" + _query({"after": after, "type": type, "limit": limit}))

    def iter(self, *, after: Optional[int] = None, type: Optional[str] = None, limit: Optional[int] = None) -> Iterator[Event]:
        """Yields every event after `after`, following the cursor until caught up.

        Store the last yielded event's `id` and pass it as `after` next time to resume exactly there.
        """
        cursor = after
        while True:
            page = self.list(after=cursor, type=type, limit=limit)
            if not page["data"]:
                return
            for event in page["data"]:
                yield event
            cursor = page["next_after"]


class StatsResource(_Resource):
    def get(self, *, days: Optional[int] = None) -> Stats:
        """GET /v1/stats: events per UTC day for the last `days` (1-90, default 30), totals and rates."""
        return self._c.request("GET", "/v1/stats" + _query({"days": days}))


class Templates(_Resource):
    def create(self, *, name: str, subject: str, text: Optional[str] = None, html: Optional[str] = None) -> Template:
        return self._c.request("POST", "/v1/templates", {"name": name, "subject": subject, "text": text, "html": html})

    def list(self) -> TemplateList:
        return self._c.request("GET", "/v1/templates")

    def get(self, id: str) -> Template:
        return self._c.request("GET", f"/v1/templates/{_seg(id)}")

    def update(self, id: str, *, name: str, subject: str, text: Optional[str] = None, html: Optional[str] = None) -> Template:
        """PUT /v1/templates/{id}: replaces the whole template (omitted text/html become empty)."""
        return self._c.request("PUT", f"/v1/templates/{_seg(id)}", {"name": name, "subject": subject, "text": text, "html": html})

    def delete(self, id: str) -> None:
        self._c.request("DELETE", f"/v1/templates/{_seg(id)}")

    def preview(self, id: str, vars: Optional[Mapping[str, Any]] = None) -> TemplatePreview:
        """POST /v1/templates/{id}/preview: renders with `vars` exactly as delivery would (no tracking)."""
        return self._c.request("POST", f"/v1/templates/{_seg(id)}/preview", {"vars": dict(vars or {})}, retry=True)


    def preview_draft(self, *, subject: str, text: Optional[str] = None, html: Optional[str] = None, vars: Optional[Mapping[str, Any]] = None) -> TemplatePreview:
        """POST /v1/templates/preview: renders unsaved content with `vars`."""
        body = {"subject": subject, "text": text, "html": html, "vars": dict(vars or {})}
        return self._c.request("POST", "/v1/templates/preview", body, retry=True)


class Domains(_Resource):
    def create(self, name: str) -> Domain:
        """POST /v1/domains: registers a sending domain and returns the DNS records to publish."""
        return self._c.request("POST", "/v1/domains", {"name": name})

    def list(self) -> DomainList:
        return self._c.request("GET", "/v1/domains")

    def get(self, id: str) -> Domain:
        return self._c.request("GET", f"/v1/domains/{_seg(id)}")

    def verify(self, id: str) -> Domain:
        """POST /v1/domains/{id}/verify: checks the DNS records now; `verified` turns true when all pass."""
        return self._c.request("POST", f"/v1/domains/{_seg(id)}/verify", retry=True)

    def update(self, id: str, *, tracking_host: Optional[str]) -> Domain:
        """PATCH /v1/domains/{id}: set the tracking host (a subdomain, e.g. "links.mail.example.com") or None to remove it."""
        return self._c.request("PATCH", f"/v1/domains/{_seg(id)}", {"tracking_host": tracking_host}, retry=True)

    def delete(self, id: str) -> None:
        self._c.request("DELETE", f"/v1/domains/{_seg(id)}")


class ApiKeys(_Resource):
    def create(self) -> CreatedApiKey:
        """POST /v1/api-keys: the `key` is shown once; store it now."""
        return self._c.request("POST", "/v1/api-keys")

    def list(self) -> ApiKeyList:
        return self._c.request("GET", "/v1/api-keys")

    def revoke(self, id: str) -> None:
        self._c.request("DELETE", f"/v1/api-keys/{_seg(id)}")


class Suppressions(_Resource):
    def add(self, email: str, *, reason: Optional[str] = None, scope: Optional[str] = None) -> None:
        """POST /v1/suppressions: reason manual|unsubscribe|complaint (default manual), scope all|bulk (default all)."""
        body: Dict[str, Any] = {"email": email}
        if reason is not None:
            body["reason"] = reason
        if scope is not None:
            body["scope"] = scope
        self._c.request("POST", "/v1/suppressions", body, retry=True)  # an upsert: safe to repeat

    def list(self, *, before: Optional[TimeLike] = None, limit: Optional[int] = None) -> SuppressionPage:
        return self._c.request("GET", "/v1/suppressions" + _query({"before": before, "limit": limit}))

    def get(self, email: str) -> SuppressionLookup:
        """GET /v1/suppressions/{email}: every entry that blocks this address, global ones included."""
        return self._c.request("GET", f"/v1/suppressions/{_seg(email)}")

    def delete(self, email: str) -> None:
        self._c.request("DELETE", f"/v1/suppressions/{_seg(email)}")


class Webhooks(_Resource):
    def create(self, url: str, events: Optional[List[str]] = None) -> CreatedWebhook:
        """POST /v1/webhooks: `events` empty or omitted = every event. The `secret` is shown once."""
        return self._c.request("POST", "/v1/webhooks", {"url": url, "events": list(events or [])})

    def list(self) -> WebhookList:
        return self._c.request("GET", "/v1/webhooks")

    def update(self, id: str, *, url: Optional[str] = None, events: Optional[List[str]] = None, enabled: Optional[bool] = None) -> Webhook:
        """PATCH /v1/webhooks/{id}: change only what you pass. enabled=True re-enables a disabled endpoint
        (missed events are not replayed; backfill from the event feed), enabled=False disables it."""
        body: Dict[str, Any] = {}
        if url is not None:
            body["url"] = url
        if events is not None:
            body["events"] = list(events)
        if enabled is not None:
            body["enabled"] = enabled
        return self._c.request("PATCH", f"/v1/webhooks/{_seg(id)}", body, retry=True)

    def delete(self, id: str) -> None:
        self._c.request("DELETE", f"/v1/webhooks/{_seg(id)}")

    def rotate(self, id: str) -> RotatedSecret:
        """POST /v1/webhooks/{id}/rotate: new secret; the old one keeps signing alongside for 24 hours."""
        return self._c.request("POST", f"/v1/webhooks/{_seg(id)}/rotate")

    def test(self, id: str) -> WebhookTestResult:
        """POST /v1/webhooks/{id}/test: sends a signed `webhook.test` event now."""
        return self._c.request("POST", f"/v1/webhooks/{_seg(id)}/test")

    def deliveries(self, id: str) -> WebhookDeliveryList:
        """GET /v1/webhooks/{id}/deliveries: the latest 100 delivery attempts to this endpoint."""
        return self._c.request("GET", f"/v1/webhooks/{_seg(id)}/deliveries")

