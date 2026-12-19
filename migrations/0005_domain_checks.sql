alter table domains
    add column checks          jsonb not null default '{}',
    add column last_checked_at timestamptz;
