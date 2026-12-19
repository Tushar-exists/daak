alter table tenants
    add column daily_quota  int not null default 1000,   -- messages accepted per UTC day; operator raises it
    add column pause_reason text,
    add column paused_at    timestamptz;

create table tenant_usage (
    tenant_id uuid not null references tenants(id),
    day       date not null,
    accepted  int not null default 0,
    primary key (tenant_id, day)
);

-- Auto-pause looks at recent outcomes per tenant.
create index events_tenant_recent on events (tenant_id, at);
