create unlogged table oauth_broker_handoffs (
  handoff_id text primary key,
  provider text not null,
  mode text not null check (mode in ('mobile', 'web', 'poll')),
  poll_token_sha256 bytea not null,
  client_ip text not null default '',
  status text not null default 'pending' check (status in ('pending', 'ready', 'error')),
  code text,
  iss text,
  error text,
  error_description text,
  expires_at timestamptz not null,
  created_at timestamptz not null default now()
);

create index oauth_broker_handoffs_expires_at
  on oauth_broker_handoffs (expires_at);

create index oauth_broker_handoffs_client_ip_expires_at
  on oauth_broker_handoffs (client_ip, expires_at);
