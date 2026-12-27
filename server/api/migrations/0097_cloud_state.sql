-- Cloud-Canonical State (Wave 1B): Multi-slot ARK keybags, user identity keys,
-- append-only Key Transparency log, generic scope epochs & wraps, PII-free
-- cloud state objects, presigned upload tickets, and hot turn delta buffers.

create table account_keybags (
  user_id text primary key references users(id) on delete cascade,
  version integer not null default 1 check (version >= 1),
  ark_fingerprint text not null check (ark_fingerprint ~ '^[0-9a-f]{64}$'),
  updated_by text not null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create table account_key_slots (
  id uuid primary key,
  user_id text not null references account_keybags(user_id) on delete cascade,
  slot_type text not null check (slot_type in ('device', 'prf', 'recovery', 'passphrase', 'web_session')),
  slot_ref text,
  wrapped_ark text not null,
  kdf_params jsonb not null default '{}'::jsonb,
  aad_context text not null,
  created_by text not null,
  revoked_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index account_key_slots_by_user
  on account_key_slots (user_id, created_at);

create unique index account_key_slots_active_ref
  on account_key_slots (user_id, slot_type, slot_ref)
  where revoked_at is null and slot_ref is not null;

create table user_identity_keys (
  user_id text primary key references users(id) on delete cascade,
  key_version integer not null default 1 check (key_version >= 1),
  ed25519_pub text not null,
  x25519_pub text not null,
  pq_pub text,
  binding_signature text not null,
  created_at timestamptz not null default now(),
  rotated_at timestamptz
);

create table key_transparency_log (
  id bigserial primary key,
  scope_id text check (scope_id is null or scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  user_id text not null references users(id) on delete cascade,
  event_type text not null check (event_type in ('bind', 'rotate', 'revoke')),
  key_version integer not null check (key_version >= 1),
  ed25519_pub text not null,
  x25519_pub text not null,
  pq_pub text,
  binding_signature text not null,
  prev_hash text not null check (prev_hash ~ '^[0-9a-f]{64}$'),
  entry_hash text not null unique check (entry_hash ~ '^[0-9a-f]{64}$'),
  actor_user_id text not null,
  created_at timestamptz not null default now()
);

create index key_transparency_log_by_scope
  on key_transparency_log (scope_id, id)
  where scope_id is not null;

create index key_transparency_log_by_user
  on key_transparency_log (user_id, id);

create table scope_epochs (
  scope_id text not null check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  epoch integer not null check (epoch >= 1),
  owner_user_id text not null references users(id) on delete cascade,
  share_history boolean not null default true,
  rotate_required boolean not null default false,
  org_recovery_slot text,
  epoch_history_blob text,
  created_by text not null,
  created_at timestamptz not null default now(),
  rotated_at timestamptz,
  primary key (scope_id, epoch)
);

create index scope_epochs_by_owner
  on scope_epochs (owner_user_id, scope_id);

create table scope_members (
  scope_id text not null check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  user_id text not null references users(id) on delete cascade,
  role text not null check (role in ('owner', 'member')),
  added_by text not null,
  added_at timestamptz not null default now(),
  revoked_at timestamptz,
  revoked_by text,
  primary key (scope_id, user_id)
);

create index scope_members_active_by_user
  on scope_members (user_id, scope_id)
  where revoked_at is null;

create table scope_epoch_wraps (
  scope_id text not null,
  epoch integer not null,
  member_user_id text not null references users(id) on delete cascade,
  recipient_key_version integer not null check (recipient_key_version >= 1),
  wrapped_epoch_key text not null,
  wrapped_by text not null,
  revoked_at timestamptz,
  created_at timestamptz not null default now(),
  primary key (scope_id, epoch, member_user_id),
  foreign key (scope_id, epoch) references scope_epochs(scope_id, epoch) on delete cascade
);

create index scope_epoch_wraps_active_by_member
  on scope_epoch_wraps (member_user_id, scope_id, epoch)
  where revoked_at is null;

create table cloud_state_objects (
  object_id uuid primary key,
  scope_id text not null check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  owner_user_id text not null references users(id) on delete cascade,
  tier text not null check (tier in ('brain', 'archive', 'media')),
  epoch integer not null check (epoch >= 1),
  wrapped_dek text,
  r2_key text not null unique,
  size_bytes bigint not null check (size_bytes >= 0),
  content_hmac text not null check (content_hmac ~ '^[0-9a-f]{64}$'),
  ttl_expires_at timestamptz,
  deleted_at timestamptz,
  r2_deleted_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  foreign key (scope_id, epoch) references scope_epochs(scope_id, epoch) on delete cascade,
  check (
    (deleted_at is null and wrapped_dek is not null)
    or (deleted_at is not null and wrapped_dek is null)
  )
);

create index cloud_state_objects_active_by_scope
  on cloud_state_objects (scope_id, updated_at desc)
  where deleted_at is null;

create index cloud_state_objects_active_by_owner_tier
  on cloud_state_objects (owner_user_id, tier)
  where deleted_at is null;

create index cloud_state_objects_pending_r2_delete
  on cloud_state_objects (deleted_at)
  where deleted_at is not null and r2_deleted_at is null;

create index cloud_state_objects_expiring
  on cloud_state_objects (ttl_expires_at)
  where ttl_expires_at is not null and deleted_at is null;

create table cloud_state_uploads (
  upload_id uuid primary key,
  object_id uuid not null,
  scope_id text not null check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  owner_user_id text not null references users(id) on delete cascade,
  tier text not null check (tier in ('brain', 'archive', 'media')),
  epoch integer not null check (epoch >= 1),
  r2_key text not null unique,
  declared_size_bytes bigint not null check (declared_size_bytes >= 16),
  expires_at timestamptz not null,
  created_at timestamptz not null default now(),
  foreign key (scope_id, epoch) references scope_epochs(scope_id, epoch) on delete cascade
);

create index cloud_state_uploads_by_owner
  on cloud_state_uploads (owner_user_id, expires_at);

create index cloud_state_uploads_by_object
  on cloud_state_uploads (object_id, expires_at);

create table cloud_state_deltas (
  id bigserial primary key,
  object_id uuid not null references cloud_state_objects(object_id) on delete cascade,
  scope_id text not null check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  owner_user_id text not null references users(id) on delete cascade,
  seq integer not null check (seq >= 1),
  epoch integer not null check (epoch >= 1),
  sealed_delta text not null,
  size_bytes integer not null check (size_bytes >= 1),
  compacted_at timestamptz,
  created_at timestamptz not null default now(),
  unique (object_id, seq)
);

create index cloud_state_deltas_uncompacted
  on cloud_state_deltas (object_id, seq)
  where compacted_at is null;
