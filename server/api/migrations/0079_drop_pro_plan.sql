-- Drop the Pro plan, its gifts, and the seat-pause state that only existed for a person's own Pro.
drop table plan_gifts;

delete from billing_calls where action = 'settle_seat_pause';

alter table billing_calls
  drop constraint billing_calls_action_check,
  drop column user_id,
  drop column refund_amount,
  add constraint billing_calls_action_check
    check (action in ('cancel_now', 'cancel_at_period_end', 'keep_cancel', 'refund'));

delete from billing_checkouts where product = 'pro';

alter table billing_checkouts
  drop constraint billing_checkouts_product_check,
  add constraint billing_checkouts_product_check
    check (product in ('team', 'shed', 'shed_always_on', 'shed_large'));

delete from subscriptions where product = 'pro';
update subscriptions
  set next_product = null, next_interval = null, next_quantity = null
  where next_product = 'pro';

drop index subscriptions_one_plan;
create unique index subscriptions_one_plan on subscriptions (customer_id)
  where status <> 'ended' and product = 'team';

alter table subscriptions
  drop constraint subscriptions_product_check,
  drop constraint subscriptions_next_product_check,
  drop column paused_for_seat_at,
  drop column paid_left,
  drop column resumes_at,
  drop column seat_pause_asked_for,
  drop column kept_without_refund_at,
  drop column resume_asked_at,
  drop column resume_asked_for,
  add constraint subscriptions_product_check
    check (product in ('team', 'shed', 'shed_always_on', 'shed_large')),
  add constraint subscriptions_next_product_check
    check (next_product in ('team', 'shed', 'shed_always_on', 'shed_large'));

delete from invoices
  where exists (
    select 1 from jsonb_array_elements(lines) as line
    where line->>'product' = 'pro'
  );

alter table invoices
  drop column kept_refund,
  drop column kept_refunded_at,
  drop column kept_refund_refused_at,
  drop column kept_refund_check_at;
