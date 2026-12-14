-- Simplify vault_uses to one live host-level row per (user_id, entry_id, host_key),
-- scrubbing legacy agent actor names and use counts, dropping rows older than 30 days,
-- and removing ghost rows whose vault entry was deleted.

delete from vault_uses
where last_at < now() - interval '30 days'
   or not exists (
     select 1
     from vault_entries
     where vault_entries.user_id = vault_uses.user_id
       and vault_entries.id = vault_uses.entry_id
   );

delete from vault_uses
where id in (
  select id
  from (
    select
      id,
      row_number() over (
        partition by user_id, entry_id, host_key
        order by last_at desc, id desc
      ) as rn
    from vault_uses
  ) ranked
  where rn > 1
);

update vault_uses
set actor = 'host',
    count = 1,
    first_at = last_at
where actor <> 'host'
   or count <> 1
   or first_at <> last_at;

drop index if exists vault_uses_by_day;

create unique index vault_uses_by_entry_host on vault_uses (user_id, entry_id, host_key);
