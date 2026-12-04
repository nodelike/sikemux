-- Admin-managed Git org prefixes and single repo slugs for org auto-discovery.
create table org_repo_rules (
  id uuid primary key default gen_random_uuid(),
  org_id uuid not null references orgs (id) on delete cascade,
  kind text not null check (kind in ('git_org', 'repo')),
  host text not null,
  owner text not null,
  repo text,
  added_by text not null,
  created_at timestamptz not null default now(),
  check ((kind = 'git_org' and repo is null) or (kind = 'repo' and repo is not null))
);

create unique index org_repo_rules_git_org_unique
  on org_repo_rules (org_id, host, owner) where kind = 'git_org';

create unique index org_repo_rules_repo_unique
  on org_repo_rules (org_id, host, owner, repo) where kind = 'repo';

create index org_repo_rules_org_idx
  on org_repo_rules (org_id, created_at, id);
