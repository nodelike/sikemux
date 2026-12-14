create unlogged table auth_taken_signatures (
  signature text primary key,
  expires_at timestamptz not null
);

create index auth_taken_signatures_expires_at
  on auth_taken_signatures (expires_at);
