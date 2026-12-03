alter table pages alter column expires_at drop not null;
alter table pages alter column anyone set default true;
update pages set expires_at = null, anyone = true where ended_at is null;
alter table page_uploads alter column page_expires_at drop not null;
alter table page_uploads alter column anyone set default true;
