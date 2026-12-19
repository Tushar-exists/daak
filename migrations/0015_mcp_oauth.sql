-- MCP sign-in: OAuth authorization codes (single use, 5 minutes). The access token they buy is an
-- ordinary API key, named after the client that asked for it so it can be told apart and revoked.
alter table api_keys add column name text;

create table oauth_codes (
    code_hash    bytea primary key,
    tenant_id    uuid not null references tenants(id) on delete cascade,
    user_id      uuid not null references users(id) on delete cascade,
    client_id    text not null,
    redirect_uri text not null,
    challenge    text not null,
    expires_at   timestamptz not null
);
