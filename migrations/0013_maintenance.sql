-- Small key/value state for background jobs (e.g. how far body retention has cleared).
create table maintenance (
    key   text primary key,
    value text not null
);

-- Suppression checks match on email (any tenant or global); the unique index leads with the tenant expression.
create index suppressions_email on suppressions (email);
