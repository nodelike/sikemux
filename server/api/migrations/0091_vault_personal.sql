create table vault_personal_entries (
  user_id text not null references vaults (user_id) on delete cascade,
  id text not null check (id ~ '^[0-9a-f]{64}$'),
  generation integer not null check (generation >= 1),
  sealed text not null check (sealed ~ '^[A-Za-z0-9_-]+$' and length(sealed) <= 87400),
  revision integer not null check (revision >= 1),
  updated_by text not null,
  updated_at timestamptz not null default now(),
  primary key (user_id, id)
);

-- The sealed blob is kept in the stash's file store under stored_as, so a replacement is written whole before it counts.
create table vault_personal_docs (
  user_id text not null references vaults (user_id) on delete cascade,
  id text not null check (id ~ '^[0-9a-f]{64}$'),
  stored_as text not null unique check (stored_as ~ '^[A-Za-z0-9_-]{22}$'),
  size bigint not null check (size between 1 and 33554432),
  revision integer not null check (revision >= 1),
  updated_by text not null,
  updated_at timestamptz not null default now(),
  primary key (user_id, id)
);

create table vault_host_modes (
  user_id text not null references vaults (user_id) on delete cascade,
  host_key text not null references devices (key) on delete cascade,
  mode text not null check (mode in ('full', 'on_demand')),
  set_by text not null,
  set_at timestamptz not null default now(),
  primary key (user_id, host_key)
);

create index vault_host_modes_by_host on vault_host_modes (host_key);
