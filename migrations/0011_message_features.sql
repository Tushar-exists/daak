-- Richer messages: display names, Reply-To, Cc (one row per envelope recipient), custom headers,
-- attachments, and stored templates. Content columns are cleared with raw once a message is final.
alter table messages
    add column reply_to    text[],
    add column header_to   text[],      -- the To header as written ("Name <a@x>"); null = the recipient
    add column header_cc   text[],
    add column headers     jsonb,       -- custom headers {name: value}
    add column attachments jsonb,       -- [{filename, content_type, content (base64), content_id?}]
    add column template_id uuid,
    add column origin      text not null default 'api' check (origin in ('api', 'smtp', 'broadcast'));

alter table broadcasts
    add column reply_to    text[],
    add column headers     jsonb,
    add column attachments jsonb,
    add column template_id uuid;

create table templates (
    id         uuid primary key,
    tenant_id  uuid not null references tenants(id),
    name       text not null,
    subject    text not null,
    text_body  text,
    html_body  text,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    unique (tenant_id, name)
);

-- Listing a tenant's messages newest first (ids are UUIDv7, so id order is time order).
create index messages_tenant_id on messages (tenant_id, id desc);
create index events_tenant_id on events (tenant_id, id);
-- Idempotent replays of multi-recipient sends find "key" and its "key#..." rows by byte order.
create index messages_idempotency_c on messages (tenant_id, (idempotency_key collate "C")) where idempotency_key is not null;
