-- App-scoped hash identifying a physical client installation so reinstalling
-- or rotating device keys replaces the prior entry on the same account.
alter table devices
  add column installation_id text check (installation_id ~ '^[0-9a-f]{64}$');

create index devices_by_user_installation
  on devices (user_id, platform, installation_id)
  where role = 'client' and installation_id is not null;
