-- Cloud Triggers Phase 3: cloud-backed single-poller leases with monotonic epoch fencing
-- so at most one capable online host polls mail, CI, or Rundeck per scope/poller_key.

create table scope_poller_leases (
  scope_id text not null
    check (scope_id ~ '^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$'),
  poller_key text not null
    check (length(poller_key) between 1 and 256 and poller_key ~ '^[A-Za-z0-9_.:/@-]+$'),
  holder_host_key text references devices(key) on delete set null,
  lease_until timestamptz not null,
  fencing_epoch bigint not null default 1
    check (fencing_epoch >= 1),
  required_capabilities text[] not null default '{}',
  updated_at timestamptz not null default now(),
  primary key (scope_id, poller_key)
);

create index scope_poller_leases_expiry_idx
  on scope_poller_leases (lease_until);

create index scope_poller_leases_holder_idx
  on scope_poller_leases (holder_host_key)
  where holder_host_key is not null;
