"""Request and response shapes of the /v1 API. Plain dicts at runtime; TypedDicts for editors and type checkers."""

from __future__ import annotations

from typing import Any, Dict, List, Optional, TypedDict, Union

# ---------- requests ----------


class _AttachmentRequired(TypedDict):
    filename: str
    content: str  # base64 (standard alphabet, padded)


class Attachment(_AttachmentRequired, total=False):
    content_type: str  # guessed from the filename when omitted
    content_id: str  # makes it inline: reference as <img src="cid:...">


class Track(TypedDict, total=False):
    opens: bool
    clicks: bool


_ContentBase = TypedDict(
    "_ContentBase",
    {
        "from": str,
        "subject": str,
        "text": str,
        "html": str,
        "template_id": str,
        "reply_to": Union[str, List[str]],
        "headers": Dict[str, str],
        "attachments": List[Attachment],
        "lane": str,  # "transactional" | "bulk"
        "metadata": Dict[str, Any],
        "send_at": Any,  # RFC 3339 string or datetime
        "track": Track,
    },
    total=False,
)


class SendParams(_ContentBase, total=False):
    to: Union[str, List[str]]
    cc: Union[str, List[str]]
    bcc: Union[str, List[str]]
    vars: Dict[str, Any]


class Recipient(TypedDict, total=False):
    to: str
    vars: Dict[str, Any]


class BroadcastParams(_ContentBase, total=False):
    recipients: List[Recipient]


# ---------- responses ----------


class QueuedRow(TypedDict):
    id: str
    to: str
    state: str  # "queued" | "dropped"
    detail: Optional[str]


class SendResponse(TypedDict):
    id: str
    state: str
    lane: str
    detail: Optional[str]
    messages: List[QueuedRow]


class BatchRow(QueuedRow):
    index: int


class BatchResponse(TypedDict):
    data: List[BatchRow]


class Message(TypedDict):
    id: str
    to: str
    # "from" is a keyword in Python; read it as message["from"].
    subject: Optional[str]
    state: str
    lane: str
    broadcast_id: Optional[str]
    attempts: int
    last_reply: Optional[str]
    metadata: Dict[str, Any]
    source: str  # "api" | "broadcast" | "smtp"
    created_at: str
    updated_at: str


class MessageEvent(TypedDict):
    id: int
    type: str
    smtp_code: Optional[int]
    enhanced_code: Optional[str]
    bounce_kind: Optional[str]
    detail: Optional[str]
    at: str


class MessageDetail(Message):
    events: List[MessageEvent]


class MessagePage(TypedDict):
    data: List[Message]
    next_before: Optional[str]


class Event(MessageEvent):
    message_id: str
    to: Optional[str]
    metadata: Optional[Dict[str, Any]]


class EventPage(TypedDict):
    data: List[Event]
    next_after: Optional[int]


class Broadcast(TypedDict, total=False):
    id: str
    subject: str
    total: int
    send_at: str
    cancelled_at: Optional[str]
    created_at: str
    review_state: Optional[str]  # null (no review), "pending", "approved" or "rejected"
    counts: Dict[str, int]


class BroadcastPage(TypedDict):
    data: List[Broadcast]
    next_before: Optional[str]


class Stats(TypedDict):
    # Per-day event counts plus "accepted" (recipients counted against the daily quota).
    days: List[Dict[str, Any]]
    totals: Dict[str, int]
    rates: Dict[str, Optional[float]]


class Template(TypedDict):
    id: str
    name: str
    subject: str
    text: Optional[str]
    html: Optional[str]
    created_at: str
    updated_at: str


class TemplateList(TypedDict):
    data: List[Template]


class TemplatePreview(TypedDict):
    subject: str
    text: Optional[str]
    html: Optional[str]


class DnsRecord(TypedDict, total=False):
    purpose: str  # dkim | return_path | return_path_spf | dmarc | tracking
    type: str
    host: str
    value: str
    priority: int
    note: str


class DomainChecks(TypedDict, total=False):
    dkim: bool
    return_path_mx: bool
    return_path_spf: bool
    dmarc: bool
    tracking: bool  # only when a tracking host is set


class Domain(TypedDict):
    id: str
    name: str
    verified: bool
    verified_at: Optional[str]
    checks: DomainChecks
    last_checked_at: Optional[str]
    records: List[DnsRecord]
    tracking_host: Optional[str]
    tracking_verified: bool


class DomainList(TypedDict):
    data: List[Domain]


class ApiKey(TypedDict):
    id: str
    prefix: str
    created_at: str
    revoked_at: Optional[str]


class ApiKeyList(TypedDict):
    data: List[ApiKey]


class CreatedApiKey(TypedDict):
    id: str
    prefix: str
    key: str


class Suppression(TypedDict):
    email: str
    reason: str
    scope: str
    created_at: str


class SuppressionPage(TypedDict):
    data: List[Suppression]
    next_before: Optional[str]


class SuppressionLookup(TypedDict):
    email: str
    suppressed: bool
    # Each entry: {"global": bool, "reason": str, "scope": str, "created_at": str}
    entries: List[Dict[str, Any]]


class Webhook(TypedDict):
    id: str
    url: str
    events: List[str]
    failing_since: Optional[str]
    disabled_at: Optional[str]


class WebhookList(TypedDict):
    data: List[Webhook]


class CreatedWebhook(TypedDict):
    id: str
    url: str
    events: List[str]
    secret: str


class RotatedSecret(TypedDict):
    id: str
    secret: str


class WebhookTestResult(TypedDict):
    delivered: bool
    error: Optional[str]


class WebhookDelivery(TypedDict):
    id: int
    event_id: int
    event_type: str
    status: str  # pending | delivered | failed
    attempts: int
    last_error: Optional[str]
    next_try_at: str
    created_at: str


class WebhookDeliveryList(TypedDict):
    data: List[WebhookDelivery]


class Me(TypedDict):
    id: str
    name: str
    status: str
    pool: str
    transactional_allowed: bool
    today: Dict[str, int]
