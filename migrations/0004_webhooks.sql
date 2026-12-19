create table webhooks (
    id              uuid primary key,
    tenant_id       uuid not null references tenants(id),
    url             text not null,
    events          text[] not null default '{}',   -- empty = every event type
    secret_enc      bytea not null,
    secret_prev_enc bytea,                          -- still signed with for 24 h after a rotation
    rotated_at      timestamptz,
    failing_since   timestamptz,
    disabled_at     timestamptz,
    created_at      timestamptz not null default now()
);
create index webhooks_tenant on webhooks (tenant_id) where disabled_at is null;

-- The outbox. Rows are written in the same transaction as the event, so no event is ever missed.
create table webhook_deliveries (
    id          bigserial primary key,
    webhook_id  uuid not null references webhooks(id) on delete cascade,
    event_id    bigint not null references events(id),
    status      text not null default 'pending' check (status in ('pending', 'delivered', 'failed')),
    attempts    int not null default 0,
    next_try_at timestamptz not null default now(),
    last_error  text,
    created_at  timestamptz not null default now()
);
create index webhook_deliveries_due on webhook_deliveries (webhook_id, next_try_at) where status = 'pending';

create function enqueue_webhooks() returns trigger language plpgsql as $$
begin
    insert into webhook_deliveries (webhook_id, event_id)
    select w.id, new.id from webhooks w
    where w.tenant_id = new.tenant_id and w.disabled_at is null
      and (cardinality(w.events) = 0 or new.type = any(w.events));
    return new;
end $$;

create trigger events_enqueue_webhooks after insert on events
    for each row execute function enqueue_webhooks();
