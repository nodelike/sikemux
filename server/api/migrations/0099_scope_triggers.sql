-- Cloud Triggers Phase 2: org-agnostic E2EE scope trigger registry (`scope_triggers`)
-- and unified idempotent, capability-routed delivery outbox (`trigger_deliveries`).

create table scope_triggers (
  trigger_id text primary key
    check (trigger_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  scope_id text not null
    check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  user_id text not null references users(id) on delete cascade,
  kind text not null
    check (kind in ('once', 'daily', 'every', 'webhook', 'mod', 'mail', 'ci', 'rundeck')),
  schedule_spec jsonb not null default '{}'::jsonb,
  timezone text not null default 'UTC'
    check (char_length(timezone) between 1 and 128),
  next_fire_at timestamptz,
  misfire_policy text not null default 'fire_once'
    check (misfire_policy in ('fire_once', 'skip', 'catch_up_bounded')),
  required_capabilities text[] not null default '{}',
  preferred_host_key text references devices(key) on delete set null,
  target_kind text not null
    check (target_kind in ('chief', 'role', 'work', 'board', 'chat')),
  epoch integer not null default 1
    check (epoch >= 1),
  sealed_spec bytea not null,
  enabled boolean not null default true,
  paused_reason text,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  deleted_at timestamptz
);

create index scope_triggers_due_idx
  on scope_triggers (next_fire_at)
  where deleted_at is null and enabled = true and next_fire_at is not null;

create index scope_triggers_scope_idx
  on scope_triggers (scope_id, updated_at)
  where deleted_at is null;

create table trigger_deliveries (
  id bigint generated always as identity primary key,
  trigger_id text not null references scope_triggers(trigger_id) on delete cascade,
  scope_id text not null
    check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  idempotency_key text not null
    check (char_length(idempotency_key) between 1 and 256),
  due_at timestamptz not null,
  status text not null default 'queued'
    check (status in ('queued', 'leased', 'waiting_capability', 'acked', 'dead_letter')),
  lease_holder_host_key text references devices(key) on delete set null,
  lease_until timestamptz,
  fencing_epoch integer not null default 0
    check (fencing_epoch >= 0),
  required_capabilities text[] not null default '{}',
  preferred_host_key text references devices(key) on delete set null,
  attempts integer not null default 0
    check (attempts >= 0),
  retry_at timestamptz not null default now(),
  expires_at timestamptz not null,
  waiting_notified_at timestamptz,
  created_at timestamptz not null default now(),
  acked_at timestamptz,
  constraint trigger_deliveries_trigger_idem_unique unique (trigger_id, idempotency_key)
);

create index trigger_deliveries_dispatch_idx
  on trigger_deliveries (scope_id, retry_at, id)
  where status in ('queued', 'leased', 'waiting_capability');

create index trigger_deliveries_lease_idx
  on trigger_deliveries (lease_until)
  where status = 'leased';

create index trigger_deliveries_waiting_idx
  on trigger_deliveries (waiting_notified_at)
  where status = 'waiting_capability';

create index trigger_deliveries_expires_idx
  on trigger_deliveries (expires_at);
