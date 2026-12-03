-- Pending direct-to-R2 uploads for shared pages with chunked assets.
create table page_uploads (
  stored_as text primary key check (stored_as ~ '^[A-Za-z0-9_-]{22}$'),
  page_id text not null check (page_id ~ '^[A-Za-z0-9_-]{22}$'),
  user_id text not null references users (id) on delete cascade,
  stored_by text not null,
  viewer_check text not null check (viewer_check ~ '^[0-9a-f]{64}$'),
  anyone boolean not null,
  title text,
  shared_by text,
  page_expires_at timestamptz not null,
  manifest_size bigint not null check (manifest_size > 0),
  assets jsonb not null,
  expires_at timestamptz not null,
  created_at timestamptz not null default now()
);

create index page_uploads_user on page_uploads (user_id);
create index page_uploads_expiry on page_uploads (expires_at);
