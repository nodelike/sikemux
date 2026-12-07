-- Member requests to add a repository to an org's allowed repositories list.
create table org_repo_requests (
  id uuid primary key default gen_random_uuid(),
  org_id uuid not null references orgs (id) on delete cascade,
  requested_by text not null,
  target text not null,
  status text not null default 'pending' check (status in ('pending', 'approved', 'denied')),
  decided_by text,
  created_at timestamptz not null default now(),
  decided_at timestamptz,
  check (
    (status = 'pending' and decided_by is null and decided_at is null)
    or (status <> 'pending' and decided_at is not null)
  )
);

create unique index org_repo_requests_pending_unique
  on org_repo_requests (org_id, target) where status = 'pending';

create index org_repo_requests_org_status_idx
  on org_repo_requests (org_id, status, created_at, id);
