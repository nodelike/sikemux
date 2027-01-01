-- Optimistic CAS version guard for Cloud State objects (Wave 2 Track 3A).
-- Existing rows default to version 1 so concurrent writes can detect stale updates.

alter table cloud_state_objects
  add column version integer not null default 1 check (version >= 1);
