"""Official Python client for the Daak email API. Zero dependencies."""

from . import webhooks
from ._client import (
    VERSION as __version__,
    APIConnectionError,
    AuthenticationError,
    Client,
    ConflictError,
    NotFoundError,
    PermissionDeniedError,
    RateLimitError,
    SmtpIqError,
    ValidationError,
    attachment,
)
from .webhooks import WebhookVerificationError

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
    "WebhookVerificationError",
    "attachment",
    "webhooks",
    "__version__",
]
