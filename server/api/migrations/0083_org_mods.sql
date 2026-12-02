create table org_mod_counters (
  org_id uuid primary key references org_vaults (org_id) on delete cascade,
  seq bigint not null default 0 check (seq >= 0),
  sealed_bytes bigint not null default 0 check (sealed_bytes >= 0),
  file_bytes bigint not null default 0 check (file_bytes >= 0),
  cleared_seq bigint not null default 0 check (cleared_seq >= 0 and cleared_seq <= seq)
);

create table org_mod_documents (
  org_id uuid not null references org_mod_counters (org_id) on delete cascade,
  mod_id text not null check (mod_id ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
  doc_id text not null check (doc_id ~ '^[0-9a-f]{64}$'),
  generation integer not null check (generation >= 1),
  sealed text not null check (sealed ~ '^[A-Za-z0-9_-]+$' and length(sealed) <= 87400),
  removed boolean not null,
  revision integer not null check (revision >= 1),
  seq bigint not null check (seq >= 1),
  updated_by text not null,
  updated_at timestamptz not null default now(),
  primary key (org_id, mod_id, doc_id)
);

create unique index org_mod_documents_by_seq on org_mod_documents (org_id, seq);
create index org_mod_documents_removed_by_age on org_mod_documents (updated_at) where removed;

create table org_mod_purges (
  org_id uuid not null references org_mod_counters (org_id) on delete cascade,
  seq bigint not null check (seq >= 1),
  mod_id text not null check (mod_id ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
  purged_by text not null,
  purged_at timestamptz not null default now(),
  primary key (org_id, seq)
);

create index org_mod_purges_by_age on org_mod_purges (purged_at);

create table org_mod_files (
  org_id uuid not null references org_mod_counters (org_id) on delete cascade,
  mod_id text not null check (mod_id ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
  file_id text not null check (file_id ~ '^[0-9a-f]{64}$'),
  generation integer not null check (generation >= 1),
  stored_as text not null unique check (stored_as ~ '^[A-Za-z0-9_-]{22}$'),
  size bigint not null check (size >= 0),
  stored_by text not null,
  stored_at timestamptz not null default now(),
  primary key (org_id, mod_id, file_id)
);
