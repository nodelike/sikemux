-- Each org seat carries the verified email tied to that seat (from its invite, domain join,
-- or org creation), unique per org when present. Also keeps the verified address briefly on
-- work_address_sittings so Google domain joins record seat_email without attaching it to Clerk.
alter table org_users
  add column seat_email text
    check (
      seat_email is null
      or (
        seat_email = lower(seat_email)
        and length(seat_email) between 3 and 320
        and position('@' in seat_email) > 1
      )
    );

with latest_invites as (
  select distinct on (org_id, accepted_by)
    org_id,
    accepted_by as user_id,
    lower(email) as email,
    accepted_at
  from org_invites
  where accepted_by is not null
    and email is not null
  order by org_id, accepted_by, accepted_at desc nulls last, id desc
),
unique_per_org as (
  select distinct on (org_id, email)
    org_id,
    user_id,
    email
  from latest_invites
  order by org_id, email, accepted_at desc nulls last, user_id
)
update org_users as u
set seat_email = i.email
from unique_per_org as i
where u.org_id = i.org_id
  and u.user_id = i.user_id
  and u.seat_email is null;

create unique index org_users_org_seat_email_key
  on org_users (org_id, lower(seat_email))
  where seat_email is not null;

alter table work_address_sittings
  add column email text
    check (
      email is null
      or (
        email = lower(email)
        and length(email) between 3 and 320
        and position('@' in email) > 1
      )
    );
