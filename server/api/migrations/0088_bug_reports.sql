-- Lightweight dedupe and audit log for bug reports filed via sikemux-bot (no user text stored).
create table bug_reports (
  id uuid primary key default gen_random_uuid(),
  github_issue_number integer not null,
  github_issue_url text not null,
  reporter_hash text not null,
  dedupe_key text not null,
  created_at timestamptz not null default now()
);

create index bug_reports_dedupe_idx
  on bug_reports (reporter_hash, dedupe_key, created_at desc);
