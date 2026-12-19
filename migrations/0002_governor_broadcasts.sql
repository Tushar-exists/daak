-- New tenants start on the probation pool; the operator moves them to shared once their numbers hold up.
alter table tenants add column pool text not null default 'probation' check (pool in ('shared', 'probation'));

-- Our sending IPs. A spare is a shared-pool IP with a low weight, so it stays warm.
create table egress_ips (
    id         uuid primary key,
    ip         text not null unique,
    ehlo_name  text not null,               -- must match the IP's PTR record
    pool       text not null check (pool in ('shared', 'transactional', 'probation')),
    weight     int not null default 10 check (weight > 0),
    active     boolean not null default true,
    created_at timestamptz not null default now()
);

-- Warmup and shaping state per (IP, site). A site is a mailbox provider (google, microsoft, ...) or an MX domain.
create table ip_sites (
    ip_id        uuid not null references egress_ips(id),
    site         text not null,
    daily_cap    int not null,
    sent_today   int not null default 0,
    day          date not null default current_date,
    paused_until timestamptz,
    pause_reason text,
    gate_failures int not null default 0,
    reviewed_at  timestamptz not null default now(),
    primary key (ip_id, site)
);

create table broadcasts (
    id              uuid primary key,
    tenant_id       uuid not null references tenants(id),
    domain_id       uuid not null references domains(id),
    idempotency_key text,
    request_hash    bytea,
    lane            text not null check (lane in ('transactional', 'bulk')),
    mail_from       text not null,
    subject         text not null,          -- templates: {{var}} placeholders, filled per recipient at delivery
    text_body       text,
    html_body       text,
    metadata        jsonb not null default '{}',
    total           int not null,
    send_at         timestamptz not null default now(),
    cancelled_at    timestamptz,
    created_at      timestamptz not null default now(),
    unique (tenant_id, idempotency_key)
);

alter table messages
    add column broadcast_id uuid references broadcasts(id),
    add column vars         jsonb,
    add column site         text,
    add column egress_ip_id uuid references egress_ips(id),
    alter column subject drop not null;

alter table messages drop constraint messages_state_check;
alter table messages add constraint messages_state_check
    check (state in ('queued', 'sending', 'deferred', 'sent', 'bounced', 'dropped', 'expired', 'cancelled'));

-- Fair claiming walks tenants one by one.
create index messages_tenant_due on messages (tenant_id, next_attempt_at) where state in ('queued', 'deferred');
create index messages_broadcast on messages (broadcast_id) where broadcast_id is not null;
