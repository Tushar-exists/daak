-- Faster bulk intake: broadcast rows carry no idempotency key, and fair claiming uses messages_tenant_due.
alter table messages drop constraint messages_tenant_id_idempotency_key_key;
create unique index messages_idempotency on messages (tenant_id, idempotency_key) where idempotency_key is not null;
drop index messages_due;
