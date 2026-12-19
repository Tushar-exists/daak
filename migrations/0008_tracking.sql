alter table tenants
    add column track_opens  boolean not null default false,
    add column track_clicks boolean not null default false;
-- Resolved at intake (request override, else tenant default). Broadcast messages read the broadcast's flags.
alter table messages
    add column track_opens  boolean,
    add column track_clicks boolean;
alter table broadcasts
    add column track_opens  boolean not null default false,
    add column track_clicks boolean not null default false;
