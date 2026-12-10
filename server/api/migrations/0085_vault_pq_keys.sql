alter table devices
  add column vault_pq_key text
    check (vault_pq_key is null or (vault_pq_key ~ '^[A-Za-z0-9_-]+$' and length(vault_pq_key) = 1579)),
  add column vault_pq_key_signature text
    check (vault_pq_key_signature is null or (vault_pq_key_signature ~ '^[A-Za-z0-9_-]+$' and length(vault_pq_key_signature) = 86)),
  add constraint devices_vault_pq_key_pair_check
    check ((vault_pq_key is null) = (vault_pq_key_signature is null));

alter table org_vault_keys
  drop constraint org_vault_keys_wrapped_check,
  add constraint org_vault_keys_wrapped_check
    check (wrapped ~ '^[A-Za-z0-9_-]+$' and length(wrapped) <= 4096);
