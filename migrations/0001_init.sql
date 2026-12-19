create table tenants (
    id                    uuid primary key,
    name                  text not null,
    status                text not null default 'active' check (status in ('active', 'paused')),
    transactional_allowed boolean not null default false,
    created_at            timestamptz not null default now()
);

create table api_keys (
    id         uuid primary key,
    tenant_id  uuid not null references tenants(id),
    key_hash   bytea not null unique,      -- sha256 of the key; the key itself is never stored
    prefix     text not null,              -- first chars, to identify a key in logs and UI
    created_at timestamptz not null default now(),
    revoked_at timestamptz
);

create table domains (
    id               uuid primary key,
    tenant_id        uuid not null references tenants(id),
    name             text not null unique,
    dkim_selector    text not null,
    dkim_key_enc     bytea not null,        -- PKCS#1 DER private key, encrypted with MASTER_KEY
    dkim_public      text not null,         -- base64 p= value for the DNS record
    return_path_host text not null,         -- bounce.<name>; VERP addresses live here
    verified_at      timestamptz,
    created_at       timestamptz not null default now()
);

create table messages (
    id              uuid primary key,
    tenant_id       uuid not null references tenants(id),
    domain_id       uuid not null references domains(id),
    idempotency_key text,
    request_hash    bytea,                  -- sha256 of the request body, to reject key reuse with a different payload
    lane           text not null check (lane in ('transactional', 'bulk')),
    mail_from       text not null,          -- header From
    rcpt            text not null,
    rcpt_domain     text not null,
    subject         text not null,
    text_body       text,
    html_body       text,
    metadata        jsonb not null default '{}',
    raw             bytea,                  -- rendered + signed bytes, frozen at first attempt, cleared when final
    state           text not null default 'queued'
                    check (state in ('queued', 'sending', 'deferred', 'sent', 'bounced', 'dropped', 'expired')),
    attempts        int not null default 0,
    next_attempt_at timestamptz not null default now(),
    lease_until     timestamptz,
    expires_at      timestamptz not null,
    last_reply      text,
    created_at      timestamptz not null default now(),
    updated_at      timestamptz not null default now(),
    unique (tenant_id, idempotency_key)
);
create index messages_due on messages (next_attempt_at) where state in ('queued', 'deferred');
create index messages_lease on messages (lease_until) where state = 'sending';

-- tenant_id null = global (bad mailboxes). scope 'bulk' = never blocks transactional mail (unsubscribes).
create table suppressions (
    tenant_id  uuid references tenants(id),
    email      text not null,
    reason     text not null check (reason in ('hard_bounce', 'mailbox_full', 'complaint', 'unsubscribe', 'manual')),
    scope      text not null check (scope in ('all', 'bulk')),
    created_at timestamptz not null default now()
);
create unique index suppressions_key
    on suppressions (coalesce(tenant_id, '00000000-0000-0000-0000-000000000000'::uuid), email);

create table events (
    id          bigserial primary key,
    tenant_id   uuid not null,
    message_id  uuid not null,
    type        text not null,              -- queued, deferred, sent, bounced, dropped, expired, unsubscribed
    smtp_code   int,
    enhanced    text,
    bounce_kind text,
    detail      text,
    at          timestamptz not null default now()
);
create index events_message on events (message_id);
