-- Optional freeform stakeholder metadata on org groups and members (Rule #134: zero hardcoded enums).
alter table org_teams
  add column focus text check (focus is null or length(focus) between 1 and 200),
  add column owns text[] not null default '{}'::text[] check (cardinality(owns) <= 32),
  add column delegate_to text check (delegate_to is null or length(delegate_to) between 1 and 160);

alter table org_users
  add column focus text check (focus is null or length(focus) between 1 and 200),
  add column owns text[] not null default '{}'::text[] check (cardinality(owns) <= 32),
  add column delegate_to text check (delegate_to is null or length(delegate_to) between 1 and 160);
