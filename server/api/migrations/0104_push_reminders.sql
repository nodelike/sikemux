-- Wave 2E-Push: Server-side mirrored push reminders for sleeping or unreachable hosts.

create table push_reminders (
  id bigint generated always as identity primary key,
  user_id text not null references users(id) on delete cascade,
  host_id text not null references devices(key) on delete cascade,
  trigger_id text not null
    check (trigger_id ~ '^[A-Za-z0-9_.:-]{1,128}$'),
  title text not null
    check (char_length(title) between 1 and 160),
  body text not null
    check (char_length(body) between 1 and 512),
  fire_at timestamptz not null,
  cron_expr text
    check (cron_expr is null or char_length(cron_expr) between 1 and 128),
  timezone text not null default 'UTC'
    check (char_length(timezone) between 1 and 128),
  status text not null default 'pending'
    check (status in ('pending', 'fired', 'cancelled', 'acked_by_host')),
  dedup_key text not null
    check (char_length(dedup_key) between 1 and 256),
  lease_until timestamptz,
  attempts integer not null default 0
    check (attempts >= 0),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  constraint push_reminders_user_dedup_unique unique (user_id, dedup_key)
);

create index push_reminders_due_idx
  on push_reminders (fire_at, id)
  where status = 'pending';

create index push_reminders_user_trigger_idx
  on push_reminders (user_id, host_id, trigger_id)
  where status = 'pending';

create index push_reminders_host_idx
  on push_reminders (host_id);

create index push_reminders_purge_idx
  on push_reminders (updated_at)
  where status in ('fired', 'cancelled', 'acked_by_host');
