-- Unified external link E2EE threads, sender posts, agent status, and encrypted attachments.

alter table external_requests
  add column e2ee boolean not null default false,
  add column preview_sealed text,
  add column agent_status text not null default 'idle'
    check (agent_status in ('idle', 'working')),
  add column agent_status_label text,
  add column agent_status_sealed text,
  add column agent_status_updated_at timestamptz,
  add column page_revision text,
  add column page_updated_at timestamptz;

alter table external_request_responses
  drop constraint if exists external_request_responses_action_check,
  add constraint external_request_responses_action_check
    check (action in ('approve', 'request_changes', 'upload', 'forward', 'reply', 'revise')),
  add column author_role text not null default 'recipient'
    check (author_role in ('recipient', 'sender')),
  add column is_agent boolean not null default false,
  add column payload_sealed text,
  add column page_id text references pages(id) on delete set null,
  add column page_revision text;

alter table external_request_uploads
  add column author_role text not null default 'recipient'
    check (author_role in ('recipient', 'sender')),
  add column encrypted boolean not null default false,
  add column meta_sealed text;

create index if not exists idx_external_request_responses_page_id
  on external_request_responses(page_id)
  where page_id is not null;
