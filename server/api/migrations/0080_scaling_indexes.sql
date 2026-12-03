create index shares_by_user on shares (user_id);
create index shares_ended_by_age on shares (ended_at) where ended_at is not null;
create index shares_open_by_expiry on shares (expires_at) where ended_at is null;
create index update_channels_live on update_channels (channel, assigned_at desc) where withdrawn_at is null;
create index update_channels_by_update on update_channels (update_id);
