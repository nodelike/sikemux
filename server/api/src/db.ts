import {
  Kysely,
  PostgresDialect,
  sql,
  type ColumnType,
  type Generated,
} from "kysely";
import type {
  AccountEventType,
  AskInboxCloseReason,
  AskInboxStatus,
  BillingInterval,
  BillingProductId,
  InvoiceLine,
  InvoiceReason,
  InvoiceStatus,
  SubscriptionStatus,
  ApnsEnvironment,
  Channel,
  FollowedChannel,
  DeviceRole,
  ExternalRequestAction,
  ExternalRequestAgentState,
  ExternalRequestAuthorRole,
  ExternalRequestDelegationHop,
  ExternalRequestEntryAction,
  ExternalRequestPolicy,
  ExternalRequestStatus,
  HookHeader,
  HookMethod,
  OrgDomainJoining,
  OrgRepoRequestStatus,
  OrgRepoRuleKind,
  OrgRuleAdding,
  OrgRole,
  Platform,
  PushApp,
  PushPlatform,
  RevokeReason,
  ShareEndReason,
  StashKind,
  StashLink,
  StashPreview,
  StashTarget,
  VaultHostMode,
  WorkLedgerEventKind,
  WorkLedgerStatus,
} from "@sikemux/protocol";
import pg from "pg";

import type { Logger } from "./log.ts";

type CreatedAt = ColumnType<Date, never, never>;

export type FoldWhy =
  "invite" | "share" | "browser" | "domain" | "address" | "seat";

/** The tables the API reads and writes. Each one arrives with the migration that creates it. */
export type OrgLogoMime = "image/png" | "image/jpeg" | "image/webp";

export interface Tables {
  users: {
    id: string;
    created_at: CreatedAt;
    deleted_at: ColumnType<Date | null, never, Date | null>;
    clerk_deleted_at: ColumnType<Date | null, never, Date | null>;
    clerk_attempts: ColumnType<number, never, number>;
    clerk_retry_at: ColumnType<Date | null, never, Date | null>;
    purge_after: ColumnType<Date | null, never, Date | null>;
    billing_attempts: ColumnType<number, never, number>;
    billing_retry_at: ColumnType<Date | null, never, Date | null>;
    events_pruned_through: ColumnType<string, never, string | number>;
    stash_seen_at: ColumnType<Date | null, never, Date>;
    staff: ColumnType<boolean, never, boolean>;
    admitted_at: ColumnType<Date | null, Date | undefined, Date>;
    frozen_at: ColumnType<Date | null, never, Date | null>;
    new_kept_at: ColumnType<Date | null, never, Date>;
    strip_attempts: ColumnType<number, never, number>;
    strip_retry_at: ColumnType<Date | null, never, Date | null>;
  };
  address_proofs: {
    id: Generated<string>;
    address_hash: Buffer;
    user_id: string;
    domain: string;
    org_id: string | null;
    via: "fold" | "google";
    proven_at: ColumnType<Date, never, never>;
  };
  account_folds: {
    id: Generated<string>;
    from_user: ColumnType<string | null, string | undefined, string>;
    into_user: ColumnType<string | null, string | undefined, string>;
    secret_hash: Buffer;
    why: FoldWhy;
    org_id: string | null;
    address_hash: ColumnType<Buffer | null, Buffer | undefined, Buffer>;
    domain: ColumnType<string | null, string | undefined, string>;
    created_at: CreatedAt;
    expires_at: Date;
    done_at: ColumnType<Date | null, never, Date>;
    started_session: ColumnType<
      string | null,
      string | null | undefined,
      never
    >;
  };
  events: {
    id: Generated<string>;
    user_id: string;
    type: AccountEventType;
    subject: string | null;
    subject_role: DeviceRole | null;
    reason: RevokeReason | null;
    meta: ColumnType<
      Record<string, unknown> | null,
      string | null | undefined,
      string | null
    >;
    at: CreatedAt;
  };
  work_address_sittings: {
    id: Generated<string>;
    user_id: string;
    state_hash: Buffer;
    nonce: string;
    verifier: string;
    address_hash: Buffer | null;
    email: ColumnType<string | null, string | null | undefined, string | null>;
    created_at: CreatedAt;
    proven_at: Date | null;
    joined_at: Date | null;
  };
  sign_in_removals: {
    id: Generated<string>;
    user_id: string;
    address_id: string;
    domain: string;
    org_name: string | null;
    provider: string | null;
    removed_at: CreatedAt;
    told_at: Date | null;
    end_sessions_from: Date | null;
    swept_from: Date | null;
    address_seen_id: string | null;
    rerun_attempts: Generated<number>;
    rerun_at: Generated<Date>;
  };
  addresses_seen: {
    id: Generated<string>;
    user_id: string;
    address_hash: Buffer;
    domain_hash: Buffer;
    first_seen: Date;
    ended_at: Date | null;
    could_sign_in: Generated<boolean>;
  };
  host_removal_sign_outs: {
    id: Generated<string>;
    user_id: string;
    kept_session: string | null;
    removed_at: CreatedAt;
    clerk_attempts: Generated<number>;
    clerk_retry_at: Generated<Date>;
    done_at: Date | null;
  };
  ended_sessions: {
    session_id: string;
    user_id: string;
    made_at: Date;
    ended_at: ColumnType<Date | null, Date | null | undefined, Date>;
    clerk_attempts: Generated<number>;
    clerk_retry_at: Generated<Date>;
    cause: Generated<"work_address" | "device_removed">;
  };
  removed_devices: {
    key: string;
    user_id: string;
    role: DeviceRole;
    reason: RevokeReason;
    acked_event_id: string | number;
    clerk_session_id: string | null;
    clerk_revoked_at: ColumnType<Date | null, never, Date | null>;
    clerk_attempts: ColumnType<number, never, number>;
    clerk_retry_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    removed_at: CreatedAt;
  };
  devices: {
    key: string;
    user_id: string;
    role: DeviceRole;
    name: string;
    platform: Platform;
    channel: Channel | null;
    /** The releases the host last said it follows, and when. */
    followed_channel: ColumnType<
      FollowedChannel | null,
      never,
      FollowedChannel | null
    >;
    followed_at: ColumnType<Date | null, never, Date | null>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, never, Date>;
    last_seen_at: ColumnType<Date | null, never, Date | null>;
    acked_event_id: ColumnType<
      string,
      string | number | undefined,
      string | number
    >;
    clerk_session_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >; /** The host that added this client to the account, when a host did. */
    registered_by: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    /** Its join tickets say it never signs for the person. */
    hands_only: ColumnType<boolean, boolean | undefined, boolean>;
    installation_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    sign_in_session: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    mac_signed_in_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    vault_pq_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    vault_pq_key_signature: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
  };
  challenges: {
    nonce: string;
    user_id: string;
    expires_at: Date;
    mac_signed_in_at: Date | null;
  };
  host_sign_ins: {
    code_hash: string;
    user_code: string;
    key: string;
    name: string;
    platform: Platform;
    channel: Channel;
    approved_by: string | null;
    approved_session: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    approved_mac_signed_in_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    approved_by_host: Generated<boolean>;
    requested_from: string | null;
    created_at: CreatedAt;
    expires_at: Date;
  };
  push_tokens: {
    device_key: string;
    platform: PushPlatform;
    app: PushApp;
    apns_environment: ApnsEnvironment | null;
    token: string;
    updated_at: ColumnType<Date, never, Date>;
    last_ok_at: ColumnType<Date | null, never, Date | null>;
    failures: ColumnType<number, never, number>;
  };
  shares: {
    id: string;
    user_id: string;
    host_key: string;
    created_at: CreatedAt;
    expires_at: Date;
    ended_at: ColumnType<Date | null, never, Date | null>;
    ended_reason: ColumnType<
      ShareEndReason | null,
      never,
      ShareEndReason | null
    >;
    viewer_check: string | null;
    anyone: ColumnType<boolean, boolean | undefined, boolean>;
  };
  stash_items: {
    id: string;
    user_id: string;
    kind: StashKind;
    url: string | null;
    text: string | null;
    note: string | null;
    name: string | null;
    mime: string | null;
    size: ColumnType<string | null, number | null, never>;
    preview: ColumnType<StashPreview | null, string | null, string | null>;
    /** On text and prompts, the links written in its words, each with its page's preview. */
    links: ColumnType<
      StashLink[] | null,
      string | null | undefined,
      string | null
    >;
    target: ColumnType<StashTarget | null, string | null, never>;
    from_device: string | null;
    created_at: CreatedAt;
    taken_at: ColumnType<Date | null, never, Date | null>;
    /** The prompt this file is attached to. */
    prompt_id: ColumnType<string | null, string | null | undefined, never>;
    /** On a prompt, how many of its attachments have yet to arrive; it stays hidden until none. */
    attachments_missing: ColumnType<number, number | undefined, number>;
  };
  hooks: {
    id: string;
    user_id: string;
    host_key: string | null;
    token_sha256: Buffer;
    created_at: CreatedAt;
    scope_id: string | null;
    trigger_id: string | null;
    seal_pubkey_id: string | null;
    seal_pubkey: string | null;
    required_capabilities: ColumnType<string[], string[] | undefined, string[]>;
    ttl_seconds: ColumnType<number, number | undefined, number>;
  };
  hook_deliveries: {
    id: Generated<string>;
    hook_id: string;
    host_key: string | null;
    received_at: CreatedAt;
    method: HookMethod;
    headers: ColumnType<HookHeader[], string, string>;
    query: string;
    body: Buffer;
    attempts: ColumnType<number, never, number>;
    retry_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    scope_id: string | null;
    status: ColumnType<
      "queued" | "leased" | "waiting_capability" | "acked" | "dead_letter",
      | "queued"
      | "leased"
      | "waiting_capability"
      | "acked"
      | "dead_letter"
      | undefined,
      "queued" | "leased" | "waiting_capability" | "acked" | "dead_letter"
    >;
    lease_holder_host_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    lease_until: ColumnType<Date | null, Date | null | undefined, Date | null>;
    fencing_epoch: ColumnType<number, number | undefined, number>;
    required_capabilities: ColumnType<string[], string[] | undefined, string[]>;
    sealed_payload: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    expires_at: ColumnType<Date, Date | undefined, Date>;
  };
  vaults: {
    user_id: string;
    generation: ColumnType<number, never, number>;
    recovery_key: string;
    recovery_wrap: string;
    rotate: ColumnType<boolean, never, boolean>;
    created_by: string;
    created_at: CreatedAt;
    rotated_at: ColumnType<Date | null, never, Date>;
  };
  vault_keys: {
    user_id: string;
    host_key: string;
    generation: number;
    wrapped: string;
    wrapped_by: string;
    created_at: ColumnType<Date, never, Date>;
  };
  vault_entries: {
    id: string;
    user_id: string;
    plugin: string;
    generation: number;
    sealed: string;
    revision: number;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
    created_at: CreatedAt;
  };
  vault_ended: {
    user_id: string;
    id: string;
    revision: number;
  };
  org_vaults: {
    org_id: string;
    generation: ColumnType<number, never, number>;
    created_by: string;
    created_at: CreatedAt;
    rotated_at: ColumnType<Date | null, never, Date>;
    remade_at: ColumnType<Date | null, never, Date>;
    changes: ColumnType<string, never, never>;
  };
  org_vault_keys: {
    org_id: string;
    host_key: string;
    generation: number;
    wrapped: string;
    wrapped_by: string;
    created_at: ColumnType<Date, never, Date>;
  };
  vault_vouches: {
    user_id: string;
    host_key: string;
    by_key: string;
    at: ColumnType<string, number, number>;
    signature: string;
    introduction: string | null;
  };
  vault_personal_entries: {
    user_id: string;
    id: string;
    generation: number;
    sealed: string;
    revision: number;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
  };
  vault_personal_docs: {
    user_id: string;
    id: string;
    stored_as: string;
    size: ColumnType<string, number, number>;
    revision: number;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
  };
  vault_host_modes: {
    user_id: string;
    host_key: string;
    mode: VaultHostMode;
    set_by: string;
    set_at: ColumnType<Date, never, Date>;
  };
  org_vault_vouches: {
    org_id: string;
    host_key: string;
    member: string;
    by_key: string;
    by_member: string;
    at: ColumnType<string, number, number>;
    signature: string;
    introduction: string | null;
  };
  org_vault_entries: {
    id: string;
    org_id: string;
    kind: string;
    generation: number;
    sealed: string;
    revision: number;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
    created_at: CreatedAt;
    change: ColumnType<string, never, never>;
  };
  org_vault_ended: {
    org_id: string;
    id: string;
    revision: number;
    change: ColumnType<string, never, never>;
  };
  vault_uses: {
    id: Generated<string>;
    user_id: string;
    entry_id: string;
    plugin: string;
    host_key: string;
    actor: string;
    count: number;
    first_at: ColumnType<Date, string, string>;
    last_at: ColumnType<Date, string, string>;
  };
  mod_counters: {
    user_id: string;
    seq: ColumnType<string, never, number>;
    sealed_bytes: ColumnType<string, never, number>;
    cleared_seq: ColumnType<string, never, never>;
    file_bytes: ColumnType<string, never, number>;
  };
  mod_files: {
    user_id: string;
    mod_id: string;
    file_id: string;
    stored_as: string;
    size: ColumnType<string, number, never>;
    stored_by: string;
    stored_at: CreatedAt;
  };
  pages: {
    id: string;
    user_id: string;
    stored_as: string | null;
    size: ColumnType<string, number, number>;
    viewer_check: string;
    anyone: boolean;
    access_level: ColumnType<
      "public" | "org" | "project",
      "public" | "org" | "project" | undefined,
      "public" | "org" | "project"
    >;
    org_id: ColumnType<string | null, string | null | undefined, string | null>;
    project_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    title: string | null;
    shared_by: string | null;
    kind: string | null;
    views: ColumnType<number, never, number>;
    expires_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    ended_at: ColumnType<Date | null, never, Date | null>;
    stored_by: string;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, never, Date>;
  };
  page_uploads: {
    stored_as: string;
    page_id: string;
    user_id: string;
    stored_by: string;
    viewer_check: string;
    anyone: boolean;
    access_level: ColumnType<
      "public" | "org" | "project",
      "public" | "org" | "project" | undefined,
      never
    >;
    org_id: ColumnType<string | null, string | null | undefined, never>;
    project_id: ColumnType<string | null, string | null | undefined, never>;
    title: string | null;
    shared_by: string | null;
    kind: string | null;
    page_expires_at: ColumnType<Date | null, Date | null | undefined, never>;
    manifest_size: ColumnType<string, number, never>;
    assets: ColumnType<Array<{ id: string; size: number }>, string, never>;
    expires_at: ColumnType<Date, Date, never>;
    created_at: CreatedAt;
  };
  mod_documents: {
    user_id: string;
    mod_id: string;
    doc_id: string;
    generation: number;
    sealed: string;
    removed: boolean;
    revision: number;
    seq: ColumnType<string, number, number>;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
  };
  mod_purges: {
    user_id: string;
    seq: ColumnType<string, number, never>;
    mod_id: string;
    purged_by: string;
    purged_at: CreatedAt;
  };
  org_mod_counters: {
    org_id: string;
    seq: ColumnType<string, never, number>;
    sealed_bytes: ColumnType<string, never, number>;
    file_bytes: ColumnType<string, never, number>;
    cleared_seq: ColumnType<string, never, number>;
  };
  org_mod_documents: {
    org_id: string;
    mod_id: string;
    doc_id: string;
    generation: number;
    sealed: string;
    removed: boolean;
    revision: number;
    seq: ColumnType<string, number, number>;
    updated_by: string;
    updated_at: ColumnType<Date, never, Date>;
  };
  org_mod_purges: {
    org_id: string;
    seq: ColumnType<string, number, never>;
    mod_id: string;
    purged_by: string;
    purged_at: CreatedAt;
  };
  org_mod_files: {
    org_id: string;
    mod_id: string;
    file_id: string;
    generation: number;
    stored_as: string;
    size: ColumnType<string, number, never>;
    stored_by: string;
    stored_at: CreatedAt;
  };
  orgs: {
    id: Generated<string>;
    name: string;
    created_by: string;
    created_at: CreatedAt;
    rule_adding: Generated<OrgRuleAdding>;
    asking: Generated<boolean>;
    daily_questions: Generated<number>;
    preview_seats: ColumnType<
      number | null,
      number | null | undefined,
      number | null
    >;
  };
  team_audience: {
    only_row: Generated<boolean>;
    audience: Generated<"staff" | "nightly" | "everyone">;
    vaults_open: Generated<boolean>;
  };
  org_users: {
    id: Generated<string>;
    org_id: string;
    user_id: string;
    role: OrgRole;
    invited_by: string | null;
    seat_email: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    focus: ColumnType<string | null, string | null | undefined, string | null>;
    owns: ColumnType<string[], string[] | undefined, string[]>;
    delegate_to: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    joined_at: CreatedAt;
  };
  org_shares: {
    member_id: string;
    user_id: string;
    project: string;
    host: string;
    tapped_at: ColumnType<Date, Date | undefined, Date>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, never, Date>;
  };
  org_invites: {
    id: Generated<string>;
    org_id: string;
    role: OrgRole;
    email: ColumnType<string | null, string | null | undefined, string | null>;
    sent_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    token_hash: string;
    invited_by: string;
    created_at: CreatedAt;
    expires_at: Date;
    accepted_by: ColumnType<string | null, never, string>;
    accepted_at: ColumnType<Date | null, never, Date>;
    revoked_at: ColumnType<Date | null, never, Date>;
  };
  org_teams: {
    id: Generated<string>;
    org_id: string;
    name: string;
    focus: ColumnType<string | null, string | null | undefined, string | null>;
    owns: ColumnType<string[], string[] | undefined, string[]>;
    delegate_to: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    created_at: CreatedAt;
  };
  org_team_members: {
    team_id: string;
    member_id: string;
    added_at: CreatedAt;
  };
  org_logos: {
    org_id: string;
    id: Generated<string>;
    mime: OrgLogoMime;
    bytes: Buffer;
  };
  org_domains: {
    id: Generated<string>;
    org_id: string;
    domain: string;
    token: string;
    joining: OrgDomainJoining;
    added_by: string;
    created_at: CreatedAt;
    verified_at: Date | null;
    ours_since: Date | null;
  };
  org_repo_rules: {
    id: Generated<string>;
    org_id: string;
    kind: OrgRepoRuleKind;
    host: string;
    owner: string;
    repo: string | null;
    added_by: string;
    created_at: CreatedAt;
  };
  org_repo_requests: {
    id: Generated<string>;
    org_id: string;
    requested_by: string;
    target: string;
    status: Generated<OrgRepoRequestStatus>;
    decided_by: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    created_at: CreatedAt;
    decided_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
  };
  billing_customers: {
    id: Generated<string>;
    user_id: string | null;
    org_id: string | null;
    provider: string;
    provider_customer_id: string | null;
    paid_by: ColumnType<string | null, never, string | null>;
    created_at: CreatedAt;
  };
  billing_people: {
    provider: string;
    user_id: string;
    provider_customer_id: string;
    created_at: CreatedAt;
  };
  billing_checkouts: {
    provider: string;
    provider_checkout_id: string;
    customer_id: string;
    opened_by: string;
    provider_customer_id: string;
    product: BillingProductId;
    interval: BillingInterval;
    quantity: number;
    created_at: CreatedAt;
  };
  subscriptions: {
    id: Generated<string>;
    customer_id: string;
    provider_subscription_id: string;
    product: BillingProductId;
    interval: BillingInterval;
    quantity: number;
    status: SubscriptionStatus | "paused";
    current_period_end: Date;
    cancel_at_period_end: boolean;
    started_at: Date;
    ended_at: Date | null;
    next_product: BillingProductId | null;
    next_interval: BillingInterval | null;
    next_quantity: number | null;
    provider_updated_at: Date;
    seats_cut_to: Generated<number | null>;
    seats_cut_at: Generated<Date | null>;
    cancel_asked_at: Generated<Date | null>;
  };
  invoice_refunds: {
    provider_refund_id: string;
    invoice_id: string;
    amount: ColumnType<string, number, never>;
    at: Date;
  };
  invoices: {
    id: Generated<string>;
    customer_id: string;
    provider_subscription_id: string;
    provider_payment_id: string;
    lines: ColumnType<InvoiceLine[], string, never>;
    reason: InvoiceReason;
    amount: ColumnType<string, number, number>;
    currency: string;
    status: InvoiceStatus;
    at: Date;
    refund_requested_at: Date | null;
    refunded_at: Date | null;
  };
  billing_events: {
    provider: string;
    event_id: string;
    type: string;
    received_at: CreatedAt;
  };
  billing_strays: {
    provider: string;
    provider_id: string;
    created_at: CreatedAt;
  };
  billing_held_sales: {
    provider: string;
    provider_subscription_id: string;
    provider_checkout_id: string;
    created_at: CreatedAt;
  };
  billing_calls: {
    id: Generated<string>;
    provider: string;
    action: "cancel_now" | "cancel_at_period_end" | "keep_cancel" | "refund";
    subscription: ColumnType<
      Record<string, unknown> | null,
      string | null,
      never
    >;
    provider_payment_id: string | null;
    attempts: ColumnType<number, never, number>;
    retry_at: ColumnType<Date, never, Date>;
    created_at: CreatedAt;
  };
  audit: {
    id: Generated<string>;
    user_id: string | null;
    actor: string;
    action: string;
    subject: string | null;
    detail: ColumnType<unknown, string | undefined, never>;
    at: CreatedAt;
  };
  bug_reports: {
    id: Generated<string>;
    github_issue_number: number;
    github_issue_url: string;
    reporter_hash: string;
    dedupe_key: string;
    created_at: CreatedAt;
  };
  auth_taken_signatures: {
    signature: string;
    expires_at: Date;
  };
  account_keybags: {
    user_id: string;
    version: ColumnType<number, number | undefined, number>;
    ark_fingerprint: string;
    updated_by: string;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  account_key_slots: {
    id: string;
    user_id: string;
    slot_type: "device" | "prf" | "recovery" | "passphrase" | "web_session";
    slot_ref: string | null;
    wrapped_ark: string;
    kdf_params: ColumnType<Record<string, unknown>, string | undefined, string>;
    aad_context: string;
    created_by: string;
    revoked_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  user_identity_keys: {
    user_id: string;
    key_version: ColumnType<number, number | undefined, number>;
    ed25519_pub: string;
    x25519_pub: string;
    pq_pub: string | null;
    binding_signature: string;
    created_at: CreatedAt;
    rotated_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
  };
  key_transparency_log: {
    id: Generated<string>;
    scope_id: string | null;
    user_id: string;
    event_type: "bind" | "rotate" | "revoke";
    key_version: number;
    ed25519_pub: string;
    x25519_pub: string;
    pq_pub: string | null;
    binding_signature: string;
    prev_hash: string;
    entry_hash: string;
    actor_user_id: string;
    created_at: CreatedAt;
  };
  scope_epochs: {
    scope_id: string;
    epoch: number;
    owner_user_id: string;
    share_history: ColumnType<boolean, boolean | undefined, boolean>;
    rotate_required: ColumnType<boolean, boolean | undefined, boolean>;
    org_recovery_slot: string | null;
    epoch_history_blob: string | null;
    created_by: string;
    created_at: CreatedAt;
    rotated_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
  };
  scope_members: {
    scope_id: string;
    user_id: string;
    role: "owner" | "member";
    added_by: string;
    added_at: CreatedAt;
    revoked_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    revoked_by: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
  };
  scope_epoch_wraps: {
    scope_id: string;
    epoch: number;
    member_user_id: string;
    recipient_key_version: number;
    wrapped_epoch_key: string;
    wrapped_by: string;
    revoked_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    created_at: CreatedAt;
  };
  cloud_state_objects: {
    object_id: string;
    scope_id: string;
    owner_user_id: string;
    tier: "brain" | "archive" | "media";
    epoch: number;
    version: ColumnType<number, number | undefined, number>;
    wrapped_dek: string | null;
    r2_key: string;
    size_bytes: ColumnType<string, number, number>;
    content_hmac: string;
    ttl_expires_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    deleted_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    r2_deleted_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  cloud_state_uploads: {
    upload_id: string;
    object_id: string;
    scope_id: string;
    owner_user_id: string;
    tier: "brain" | "archive" | "media";
    epoch: number;
    r2_key: string;
    declared_size_bytes: ColumnType<string, number, number>;
    expires_at: Date;
    created_at: CreatedAt;
  };
  cloud_state_deltas: {
    id: Generated<string>;
    object_id: string;
    scope_id: string;
    owner_user_id: string;
    seq: number;
    epoch: number;
    sealed_delta: string;
    size_bytes: number;
    compacted_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    created_at: CreatedAt;
  };
  scope_triggers: {
    trigger_id: string;
    scope_id: string;
    user_id: string;
    kind:
      | "once"
      | "daily"
      | "every"
      | "webhook"
      | "mod"
      | "mail"
      | "ci"
      | "rundeck";
    schedule_spec: ColumnType<unknown, unknown, unknown>;
    timezone: string;
    next_fire_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    misfire_policy: "fire_once" | "skip" | "catch_up_bounded";
    required_capabilities: ColumnType<string[], string[] | undefined, string[]>;
    preferred_host_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    target_kind: "chief" | "role" | "work" | "board" | "chat";
    epoch: number;
    sealed_spec: Buffer;
    enabled: ColumnType<boolean, boolean | undefined, boolean>;
    paused_reason: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
    deleted_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
  };
  trigger_deliveries: {
    id: Generated<string>;
    trigger_id: string;
    scope_id: string;
    idempotency_key: string;
    due_at: Date;
    status:
      "queued" | "leased" | "waiting_capability" | "acked" | "dead_letter";
    lease_holder_host_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    lease_until: ColumnType<Date | null, Date | null | undefined, Date | null>;
    fencing_epoch: ColumnType<number, number | undefined, number>;
    required_capabilities: ColumnType<string[], string[] | undefined, string[]>;
    preferred_host_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    attempts: ColumnType<number, number | undefined, number>;
    retry_at: ColumnType<Date, Date | undefined, Date>;
    expires_at: Date;
    waiting_notified_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    created_at: CreatedAt;
    acked_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
  };
  scope_poller_leases: {
    scope_id: string;
    poller_key: string;
    holder_host_key: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    lease_until: Date;
    fencing_epoch: ColumnType<string, number | undefined, number>;
    required_capabilities: ColumnType<string[], string[] | undefined, string[]>;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  push_reminders: {
    id: Generated<string>;
    user_id: string;
    host_id: string;
    trigger_id: string;
    title: string;
    body: string;
    fire_at: Date;
    cron_expr: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    timezone: ColumnType<string, string | undefined, string>;
    status: ColumnType<
      "pending" | "fired" | "cancelled" | "acked_by_host",
      "pending" | "fired" | "cancelled" | "acked_by_host" | undefined,
      "pending" | "fired" | "cancelled" | "acked_by_host"
    >;
    dedup_key: string;
    lease_until: ColumnType<Date | null, Date | null | undefined, Date | null>;
    attempts: ColumnType<number, number | undefined, number>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  external_requests: {
    id: string;
    token_sha256: Buffer;
    user_id: string;
    host_key: string | null;
    scope_id: string | null;
    hook_id: string | null;
    page_id: string | null;
    e2ee: ColumnType<boolean, boolean | undefined, boolean>;
    title: string;
    summary: string | null;
    question: string | null;
    preview_sealed: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    payload_sealed: string | null;
    sender_label: string | null;
    recipient_label: string | null;
    allowed_actions: ColumnType<
      ExternalRequestAction[],
      ExternalRequestAction[] | undefined,
      ExternalRequestAction[]
    >;
    response_policy: ExternalRequestPolicy;
    passcode_hash: string | null;
    passcode_failures: ColumnType<number, number | undefined, number>;
    passcode_locked_until: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    max_upload_bytes: ColumnType<number, number | undefined, number>;
    max_uploads: ColumnType<number, number | undefined, number>;
    upload_count: ColumnType<number, number | undefined, number>;
    max_forward_depth: ColumnType<number, number | undefined, number>;
    forward_depth: ColumnType<number, number | undefined, number>;
    root_request_id: string;
    parent_request_id: string | null;
    forwarded_to_request_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    forwarded_to_label: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    forwarded_note: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    delegation_chain: ColumnType<
      ExternalRequestDelegationHop[],
      string | undefined,
      string
    >;
    status: ColumnType<
      ExternalRequestStatus,
      ExternalRequestStatus | undefined,
      ExternalRequestStatus
    >;
    agent_status: ColumnType<
      ExternalRequestAgentState,
      ExternalRequestAgentState | undefined,
      ExternalRequestAgentState
    >;
    agent_status_label: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    agent_status_sealed: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    agent_status_updated_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    page_revision: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    page_updated_at: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    views: ColumnType<number, number | undefined, number>;
    expires_at: Date;
    responded_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    revoked_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  external_request_responses: {
    id: string;
    request_id: string;
    root_request_id: string;
    action: ExternalRequestEntryAction;
    author_role: ColumnType<
      ExternalRequestAuthorRole,
      ExternalRequestAuthorRole | undefined,
      ExternalRequestAuthorRole
    >;
    is_agent: ColumnType<boolean, boolean | undefined, boolean>;
    actor_name: string | null;
    comment: string | null;
    payload_sealed: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    page_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    page_revision: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    metadata: ColumnType<Record<string, unknown>, string | undefined, string>;
    created_at: CreatedAt;
  };
  external_request_uploads: {
    id: string;
    request_id: string;
    root_request_id: string;
    response_id: string | null;
    author_role: ColumnType<
      ExternalRequestAuthorRole,
      ExternalRequestAuthorRole | undefined,
      ExternalRequestAuthorRole
    >;
    filename: string;
    content_type: string;
    size: number;
    sha256: string;
    encrypted: ColumnType<boolean, boolean | undefined, boolean>;
    meta_sealed: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    stored_as: string | null;
    created_at: CreatedAt;
  };
  oauth_broker_handoffs: {
    handoff_id: string;
    provider: string;
    mode: "mobile" | "web" | "poll";
    poll_token_sha256: Buffer;
    client_ip: string;
    status: "pending" | "ready" | "error";
    code: string | null;
    iss: string | null;
    error: string | null;
    error_description: string | null;
    expires_at: Date;
    created_at: CreatedAt;
  };
  ask_inbox: {
    user_id: string;
    ask_id: string;
    origin_host_id: string;
    origin_agent_id: string;
    org_id: ColumnType<string | null, string | null | undefined, string | null>;
    version: ColumnType<number, number | undefined, number>;
    status: ColumnType<
      AskInboxStatus,
      AskInboxStatus | undefined,
      AskInboxStatus
    >;
    close_reason: ColumnType<
      AskInboxCloseReason | null,
      AskInboxCloseReason | null | undefined,
      AskInboxCloseReason | null
    >;
    snoozed_until: ColumnType<
      Date | null,
      Date | null | undefined,
      Date | null
    >;
    expires_at: Date;
    ciphertext: string;
    nonce: string;
    aad: string;
    answer_ciphertext: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    answer_nonce: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    answer_aad: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    answered_by_device_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    answered_at: ColumnType<Date | null, Date | null | undefined, Date | null>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  ask_inbox_keys: {
    user_id: string;
    ask_id: string;
    recipient_device_id: string;
    recipient_role: DeviceRole;
    envelope_version: ColumnType<number, number | undefined, number>;
    wrapped_dek: string;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  work_items: {
    work_id: string;
    scope_id: string;
    epoch: number;
    version: ColumnType<number, number | undefined, number>;
    status: ColumnType<
      WorkLedgerStatus,
      WorkLedgerStatus | undefined,
      WorkLedgerStatus
    >;
    creator_user_id: string;
    owner_user_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    requester_user_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    updated_by_user_id: string;
    updated_by_device_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    ciphertext: string;
    nonce: string;
    aad: string;
    latest_event_seq: ColumnType<number, number | undefined, number>;
    created_at: CreatedAt;
    updated_at: ColumnType<Date, Date | undefined, Date>;
  };
  work_events: {
    work_id: string;
    seq: number;
    event_id: string;
    scope_id: string;
    epoch: number;
    kind: WorkLedgerEventKind;
    actor_user_id: string;
    actor_device_id: ColumnType<
      string | null,
      string | null | undefined,
      string | null
    >;
    ciphertext: string;
    nonce: string;
    aad: string;
    created_at: CreatedAt;
  };
}

export interface Database {
  pool: pg.Pool;
  db: Kysely<Tables>;
  ping(timeoutMs: number): Promise<boolean>;
  close(): Promise<void>;
}

export function openDatabase(url: string, log: Logger): Database {
  const pool = new pg.Pool({
    connectionString: url,
    max: 40,
    idleTimeoutMillis: 30_000,
    connectionTimeoutMillis: 3_000,
    application_name: "sikemux-api",
  });
  pool.on("error", (error) =>
    log.error({ err: error }, "an idle database connection failed"),
  );
  const onCheckedOutError = (error: Error) =>
    log.error({ err: error }, "a database connection failed while in use");
  pool.on("acquire", (client) => client.on("error", onCheckedOutError));
  pool.on("release", (_error, client) =>
    client.removeListener("error", onCheckedOutError),
  );
  const db = new Kysely<Tables>({ dialect: new PostgresDialect({ pool }) });

  return {
    pool,
    db,
    async ping(timeoutMs) {
      let timer: NodeJS.Timeout | undefined;
      const timeout = new Promise<false>((resolve) => {
        timer = setTimeout(() => resolve(false), timeoutMs);
      });
      const query = sql`select 1`.execute(db).then(
        () => true,
        (error: unknown) => {
          log.warn({ err: error }, "the database did not answer");
          return false;
        },
      );
      try {
        return await Promise.race([query, timeout]);
      } finally {
        clearTimeout(timer);
      }
    },
    async close() {
      await db.destroy();
      if (!pool.ended) await pool.end();
    },
  };
}
