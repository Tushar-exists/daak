-- Per-domain tracking host (e.g. links.acme.com, CNAME to our public host): open/click/unsubscribe links
-- in that domain's mail use it once DNS checks out. Certificates come from Caddy on-demand TLS.
alter table domains
    add column tracking_host        text unique,
    add column tracking_verified_at timestamptz;
