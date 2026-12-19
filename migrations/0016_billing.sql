-- Subscription billing (Razorpay). The plan sets daily_quota; the operator can still override the quota.
alter table tenants
    add column plan                     text not null default 'free',
    add column billing_status           text,          -- null, created, active, past_due, cancelled
    add column razorpay_subscription_id text unique;

-- Every webhook we accepted, by the provider's event id: dedup for retries, and an audit trail.
create table billing_events (
    event_id    text primary key,
    type        text not null,
    tenant_id   uuid,
    payload     jsonb not null,
    received_at timestamptz not null default now()
);
