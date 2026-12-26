-- Scope-bound E2EE webhooks and cloud fencing-lease delivery queue (Task #3753, Decision #1290).
-- Re-keys webhooks off host_key (making host_key a nullable preferred-home hint with ON DELETE SET NULL)
-- so removing or reinstalling a host never deletes external webhook URLs.

alter table hooks
  drop constraint hooks_host_key_fkey,
  alter column host_key drop not null,
  add constraint hooks_host_key_fkey
    foreign key (host_key) references devices (key) on delete set null,
  add column scope_id text
    check (scope_id is null or scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  add column trigger_id text
    check (trigger_id is null or (length(trigger_id) between 1 and 128)),
  add column seal_pubkey_id text
    check (seal_pubkey_id is null or (length(seal_pubkey_id) between 1 and 128)),
  add column seal_pubkey text
    check (seal_pubkey is null or (length(seal_pubkey) between 32 and 4096)),
  add column required_capabilities text[] not null default '{}'::text[],
  add column ttl_seconds integer not null default 604800
    check (ttl_seconds >= 60 and ttl_seconds <= 2592000);

create index hooks_by_scope on hooks (scope_id) where scope_id is not null;
create index hooks_by_user_scope on hooks (user_id, scope_id) where scope_id is not null;

alter table hook_deliveries
  alter column host_key drop not null,
  add column scope_id text
    check (scope_id is null or scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  add column status text not null default 'queued'
    check (status in ('queued', 'leased', 'waiting_capability', 'acked', 'dead_letter')),
  add column lease_holder_host_key text,
  add column lease_until timestamptz,
  add column fencing_epoch integer not null default 0
    check (fencing_epoch >= 0),
  add column required_capabilities text[] not null default '{}'::text[],
  add column sealed_payload text
    check (sealed_payload is null or length(sealed_payload) <= 2097152),
  add column expires_at timestamptz not null default (now() + interval '7 days');

update hook_deliveries
  set expires_at = received_at + interval '24 hours'
  where scope_id is null;

create index hook_deliveries_queue_by_scope
  on hook_deliveries (scope_id, id)
  where status in ('queued', 'leased', 'waiting_capability');
create index hook_deliveries_lease_expiry
  on hook_deliveries (lease_until)
  where status = 'leased';
create index hook_deliveries_by_expires_at
  on hook_deliveries (expires_at);
