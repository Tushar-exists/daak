-- Self-serve SaaS: verified emails, test-mode keys, usage alerts, closing accounts.

-- Email ownership. Existing logins and accepted invites count as verified (an invite link proves the inbox).
alter table users add column email_verified_at timestamptz;
update users set email_verified_at = coalesce(last_login_at, created_at, now()) where password_hash is not null;
alter table user_tokens drop constraint user_tokens_purpose_check;
alter table user_tokens add constraint user_tokens_purpose_check check (purpose in ('invite', 'reset', 'verify'));

-- Test mode: test keys' messages are simulated (never delivered, never counted) and flagged everywhere.
alter table api_keys add column test boolean not null default false;
alter table messages add column test boolean not null default false;
alter table events add column test boolean not null default false;

-- One "daily limit reached" email per account per day.
alter table tenant_usage add column limit_notified boolean not null default false;

-- Closing an account: keys revoked and logins disabled at once; everything purged 30 days later.
alter table tenants drop constraint tenants_status_check;
alter table tenants add constraint tenants_status_check check (status in ('pending', 'active', 'paused', 'rejected', 'closed'));
alter table tenants add column closed_at timestamptz;
