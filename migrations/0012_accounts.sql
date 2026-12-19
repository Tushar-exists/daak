-- Dashboard accounts, self-serve signup with vetting, and human review of broadcasts.

alter table tenants drop constraint tenants_status_check;
alter table tenants add constraint tenants_status_check check (status in ('pending', 'active', 'paused', 'rejected'));
alter table tenants
    add column website           text,
    add column use_case          text,
    add column review_broadcasts boolean not null default false,  -- self-signups start true until a human trusts them
    add column approved_at       timestamptz;

create table users (
    id            uuid primary key,
    tenant_id     uuid references tenants(id),  -- null for operators without a sending account
    email         text not null unique,
    name          text,
    password_hash text,                          -- null until an invite is accepted
    role          text not null default 'owner' check (role in ('owner', 'member')),
    is_operator   boolean not null default false,
    created_at    timestamptz not null default now(),
    last_login_at timestamptz
);

create table sessions (
    token_hash   bytea primary key,              -- sha256 of the cookie value
    user_id      uuid not null references users(id) on delete cascade,
    created_at   timestamptz not null default now(),
    expires_at   timestamptz not null
);
create index sessions_user on sessions (user_id);

-- One-time links: accept an invite (set a first password) or reset a password.
create table user_tokens (
    token_hash bytea primary key,
    user_id    uuid not null references users(id) on delete cascade,
    purpose    text not null check (purpose in ('invite', 'reset')),
    expires_at timestamptz not null,
    used_at    timestamptz
);

-- Broadcasts from tenants under review wait for a human; their messages sit in 'held'.
alter table broadcasts add column review_state text check (review_state in ('pending', 'approved', 'rejected'));
alter table messages drop constraint messages_state_check;
alter table messages add constraint messages_state_check
    check (state in ('queued', 'sending', 'deferred', 'sent', 'bounced', 'dropped', 'expired', 'cancelled', 'held'));
