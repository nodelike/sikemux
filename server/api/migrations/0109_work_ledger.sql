-- Work OS Reset Phase 2: Canonical E2EE Work Ledger (work_items CAS + work_events append-only).
-- Reuses ScopeEpoch AES-256-GCM encryption (scope_epochs), cloud-state-scope RBAC, and /v1/live push.
-- Zero plaintext titles, bodies, comments, decisions, or artifacts are stored on the server.

alter table events
  drop constraint if exists events_type_check,
  add constraint events_type_check check (
    type in (
      'device.added', 'device.changed', 'device.revoked', 'account.deleted',
      'stash.added', 'stash.changed', 'stash.removed', 'stash.seen',
      'vault.changed', 'mods.changed', 'plan.changed', 'orgs.changed',
      'shares.changed', 'catalog.changed', 'federation.changed', 'dead_drop.ready',
      'ask_inbox.changed', 'work_ledger.changed'
    )
  );

create table if not exists work_items (
  work_id text primary key
    check (work_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  scope_id text not null
    check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  epoch integer not null
    check (epoch >= 1),
  version integer not null default 1
    check (version >= 1),
  status text not null default 'open'
    check (status in ('open', 'in_progress', 'needs_you', 'waiting', 'done', 'cancelled')),
  creator_user_id text not null,
  owner_user_id text references users(id) on delete set null,
  requester_user_id text references users(id) on delete set null,
  updated_by_user_id text not null,
  updated_by_device_id text
    check (updated_by_device_id is null or updated_by_device_id ~ '^[0-9a-f]{64}$'),
  ciphertext text not null
    check (
      char_length(ciphertext) between 22 and 262144
      and ciphertext ~ '^[A-Za-z0-9_-]+$'
    ),
  nonce text not null
    check (nonce ~ '^[A-Za-z0-9_-]{16}$'),
  aad text not null
    check (char_length(aad) between 1 and 512),
  latest_event_seq integer not null default 0
    check (latest_event_seq >= 0),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  foreign key (scope_id, epoch) references scope_epochs(scope_id, epoch) on delete cascade
);

create table if not exists work_events (
  work_id text not null references work_items(work_id) on delete cascade,
  seq integer not null
    check (seq >= 1),
  event_id text not null
    check (event_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  scope_id text not null
    check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  epoch integer not null
    check (epoch >= 1),
  kind text not null
    check (kind in (
      'created',
      'updated',
      'comment',
      'decision_opened',
      'decision_answered',
      'artifact_attached',
      'status_changed',
      'assigned'
    )),
  actor_user_id text not null,
  actor_device_id text
    check (actor_device_id is null or actor_device_id ~ '^[0-9a-f]{64}$'),
  ciphertext text not null
    check (
      char_length(ciphertext) between 22 and 262144
      and ciphertext ~ '^[A-Za-z0-9_-]+$'
    ),
  nonce text not null
    check (nonce ~ '^[A-Za-z0-9_-]{16}$'),
  aad text not null
    check (char_length(aad) between 1 and 512),
  created_at timestamptz not null default now(),
  primary key (work_id, seq),
  unique (work_id, event_id),
  foreign key (scope_id, epoch) references scope_epochs(scope_id, epoch) on delete cascade
);

create index if not exists work_items_scope_updated_idx
  on work_items (scope_id, updated_at desc, work_id desc);

create index if not exists work_items_scope_status_updated_idx
  on work_items (scope_id, status, updated_at desc, work_id desc);

create index if not exists work_items_owner_status_idx
  on work_items (scope_id, owner_user_id, status, updated_at desc)
  where owner_user_id is not null;

create index if not exists work_items_requester_status_idx
  on work_items (scope_id, requester_user_id, status, updated_at desc)
  where requester_user_id is not null;

create index if not exists work_events_scope_created_idx
  on work_events (scope_id, created_at desc);
