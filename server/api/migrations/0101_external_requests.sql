-- Scoped external magic approval links (/r/<token>) without recipient login.
-- Raw capability tokens are never persisted; only their SHA-256 digests are stored.

create table external_requests (
  id text primary key,
  token_sha256 bytea not null unique,
  user_id text not null references users(id) on delete cascade,
  host_key text references devices(key) on delete set null,
  scope_id text,
  hook_id text references hooks(id) on delete set null,
  page_id text references pages(id) on delete set null,
  title text not null,
  summary text,
  question text,
  payload_sealed text,
  sender_label text,
  recipient_label text,
  allowed_actions text[] not null default array['approve', 'request_changes', 'upload', 'forward']::text[],
  response_policy text not null default 'single_use'
    check (response_policy in ('single_use', 'multi_response')),
  passcode_hash text,
  passcode_failures integer not null default 0,
  passcode_locked_until timestamptz,
  max_upload_bytes integer not null default 10485760,
  max_uploads integer not null default 5,
  upload_count integer not null default 0,
  max_forward_depth integer not null default 3,
  forward_depth integer not null default 0,
  root_request_id text not null,
  parent_request_id text references external_requests(id) on delete set null,
  forwarded_to_request_id text references external_requests(id) on delete set null,
  forwarded_to_label text,
  forwarded_note text,
  delegation_chain jsonb not null default '[]'::jsonb,
  status text not null default 'pending'
    check (status in ('pending', 'approved', 'changes_requested', 'forwarded', 'revoked', 'expired')),
  views integer not null default 0,
  expires_at timestamptz not null,
  responded_at timestamptz,
  revoked_at timestamptz,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create index external_requests_user_live
  on external_requests (user_id, created_at desc)
  where revoked_at is null;

create index external_requests_root
  on external_requests (root_request_id, created_at asc);

create index external_requests_expires
  on external_requests (expires_at);

create table external_request_responses (
  id text primary key,
  request_id text not null references external_requests(id) on delete cascade,
  root_request_id text not null,
  action text not null
    check (action in ('approve', 'request_changes', 'upload', 'forward')),
  actor_name text,
  comment text,
  metadata jsonb not null default '{}'::jsonb,
  created_at timestamptz not null default now()
);

create index external_request_responses_request
  on external_request_responses (request_id, created_at asc);

create index external_request_responses_root
  on external_request_responses (root_request_id, created_at asc);

create table external_request_uploads (
  id text primary key,
  request_id text not null references external_requests(id) on delete cascade,
  root_request_id text not null,
  response_id text references external_request_responses(id) on delete set null,
  filename text not null,
  content_type text not null,
  size integer not null,
  sha256 text not null,
  stored_as text,
  created_at timestamptz not null default now()
);

create index external_request_uploads_request
  on external_request_uploads (request_id, created_at asc);

create index external_request_uploads_root
  on external_request_uploads (root_request_id, created_at asc);
