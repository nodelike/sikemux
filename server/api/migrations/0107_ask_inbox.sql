-- Wave 2 Track 1A: Server-backed E2EE Person-Scoped Asks & Multi-Device Inbox.

alter table events
  drop constraint events_type_check,
  add constraint events_type_check check (
    type in (
      'device.added', 'device.changed', 'device.revoked', 'account.deleted',
      'stash.added', 'stash.changed', 'stash.removed', 'stash.seen',
      'vault.changed', 'mods.changed', 'plan.changed', 'orgs.changed',
      'shares.changed', 'catalog.changed', 'federation.changed', 'dead_drop.ready',
      'ask_inbox.changed'
    )
  ),
  add column if not exists meta jsonb;

create table ask_inbox (
  user_id text not null references users(id) on delete cascade,
  ask_id text not null
    check (ask_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  origin_host_id text not null
    check (origin_host_id ~ '^[0-9a-f]{64}$'),
  origin_agent_id text not null
    check (char_length(origin_agent_id) between 1 and 128),
  org_id text
    check (org_id is null or org_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  version integer not null default 1
    check (version >= 1),
  status text not null default 'open'
    check (status in ('open', 'answered', 'withdrawn', 'snoozed', 'expired')),
  close_reason text
    check (close_reason is null or close_reason in (
      'user_answered', 'user_withdrawn', 'host_revoked', 'host_stale', 'ttl_expired'
    )),
  snoozed_until timestamptz,
  expires_at timestamptz not null,
  ciphertext text not null
    check (
      char_length(ciphertext) between 22 and 262144
      and ciphertext ~ '^[A-Za-z0-9_-]+$'
    ),
  nonce text not null
    check (nonce ~ '^[A-Za-z0-9_-]{16}$'),
  aad text not null
    check (char_length(aad) between 1 and 512),
  answer_ciphertext text
    check (
      answer_ciphertext is null
      or (
        char_length(answer_ciphertext) between 22 and 262144
        and answer_ciphertext ~ '^[A-Za-z0-9_-]+$'
      )
    ),
  answer_nonce text
    check (answer_nonce is null or answer_nonce ~ '^[A-Za-z0-9_-]{16}$'),
  answer_aad text
    check (answer_aad is null or char_length(answer_aad) between 1 and 512),
  answered_by_device_id text
    check (answered_by_device_id is null or answered_by_device_id ~ '^[0-9a-f]{64}$'),
  answered_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (user_id, ask_id),
  check (
    (answer_ciphertext is null and answer_nonce is null and answer_aad is null)
    or (answer_ciphertext is not null and answer_nonce is not null and answer_aad is not null)
  )
);

create table ask_inbox_keys (
  user_id text not null,
  ask_id text not null,
  recipient_device_id text not null
    check (recipient_device_id ~ '^[0-9a-f]{64}$'),
  recipient_role text not null
    check (recipient_role in ('host', 'client')),
  envelope_version smallint not null default 1
    check (envelope_version in (1, 2, 3)),
  wrapped_dek text not null
    check (
      char_length(wrapped_dek) between 123 and 1618
      and wrapped_dek ~ '^[A-Za-z0-9_-]+$'
    ),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (user_id, ask_id, recipient_device_id),
  foreign key (user_id, ask_id) references ask_inbox(user_id, ask_id) on delete cascade
);

create index ask_inbox_user_status_updated_idx
  on ask_inbox (user_id, status, updated_at desc, ask_id desc);

create index ask_inbox_user_updated_idx
  on ask_inbox (user_id, updated_at desc, ask_id desc);

create index ask_inbox_origin_host_status_idx
  on ask_inbox (origin_host_id, status);

create index ask_inbox_active_expires_idx
  on ask_inbox (expires_at)
  where status in ('open', 'snoozed');

create index ask_inbox_snoozed_until_idx
  on ask_inbox (snoozed_until)
  where status = 'snoozed' and snoozed_until is not null;

create index ask_inbox_terminal_retention_idx
  on ask_inbox (updated_at)
  where status in ('answered', 'withdrawn', 'expired');

create index ask_inbox_keys_recipient_device_idx
  on ask_inbox_keys (recipient_device_id);
