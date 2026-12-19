-- DNS blocklist checks of our sending IPs. A listing on a blocking list (Spamhaus) takes the IP out of rotation
-- until it clears; other lists are shown to the operator without stopping the IP.
alter table egress_ips add column listed_on text[] not null default '{}';
alter table egress_ips add column blocked boolean not null default false;
alter table egress_ips add column listed_checked_at timestamptz;
