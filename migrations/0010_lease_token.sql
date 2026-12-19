-- Each claim gets its own token; every state change must present it, so a worker whose lease
-- expired (and was taken over) can't also send or overwrite the outcome.
alter table messages add column lease_token uuid;
