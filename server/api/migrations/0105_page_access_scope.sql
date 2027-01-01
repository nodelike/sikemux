-- Org-only and project-scoped access controls for shared pages and upload sessions.
-- Existing rows default to 'public' for backwards compatibility.
alter table pages
  add column access_level text not null default 'public'
    check (access_level in ('public', 'org', 'project')),
  add column org_id text,
  add column project_id text;

alter table page_uploads
  add column access_level text not null default 'public'
    check (access_level in ('public', 'org', 'project')),
  add column org_id text,
  add column project_id text;

create index pages_live_org_idx
  on pages (org_id, created_at desc)
  where ended_at is null and org_id is not null;

create index pages_live_project_idx
  on pages (org_id, project_id, created_at desc)
  where ended_at is null and project_id is not null;
