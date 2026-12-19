-- Mail to fbl@/abuse@/postmaster@ that isn't a matched ARF complaint: the abuse desk reads these.
create table abuse_reports (
    id          uuid primary key,
    rcpt        text not null,
    is_arf      boolean not null,
    raw         bytea not null,
    handled_at  timestamptz,
    received_at timestamptz not null default now()
);
create index abuse_reports_open on abuse_reports (received_at) where handled_at is null;
