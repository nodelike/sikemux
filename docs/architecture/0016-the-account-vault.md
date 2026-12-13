# ADR 0016: The account vault

- Status: Accepted
- Decision date: 2026-10-16
- Amended: 2026-10-19, to say which credentials are shared and how a per-host agent login stays
  within the vendors' terms, and that agents from a linked host use none of them until allowed;
  2026-11-11, to say how sign-ins a host already has move in, and what the server sees, how a
  host gets the key and how a shared sign-in is refreshed, and what holds against a server
  that turns hostile; 2026-11-15, to say every host on the account uses every entry, with no
  step to allow a host or narrow an entry to projects; a host an older entry's list left out
  does not take it in, and the first host on the list to reach it writes it again without the list;
  2026-11-17, by [ADR 0026](./0026-an-org-has-a-vault-of-its-own.md): an org's secrets go in a vault
  of the org's own, never in a member's account vault; 2026-11-22, to say hosts refuse a vault
  older than they last read, and read a key wrapped in a form that names its sealer; 2026-11-25,
  to say a host that requires approval wraps the key only for hosts the person let in;
  2026-12-13, to say every host trusts only hosts let in by a code, by the person or by a host it
  trusts, as an org's vault does, so a host the server alone lists never gets or seals the key

## Context

Agents run on hosts unattended and the person joins from any device
([ADR 0014](./0014-agents-run-on-hosts-and-every-client-is-a-way-in.md)). The keys and sign-ins
they need are kept per host today: model providers' keys in the Keychain on a Mac and in private
files elsewhere, and each plugin's sign-in on the host where it was made. A new host starts with
none of them, and the account's browser profile
([ADR 0015](./0015-one-browser-per-account-seen-from-every-device.md)) needs somewhere to live
when its home goes away.

## Decision

- **One vault per account holds what every host needs.** Model providers' API keys, plugin
  sign-ins such as GitHub, Jira, Bitbucket, Slack and AWS, database logins, and the saved browser
  profile. These are the person's own to place on their machines: a provider key is billed to its
  owner, which Anthropic's terms allow in "a secrets manager… for use by the customer's own
  authorized users", and a plugin sign-in was issued to Sikemux's own OAuth app for this person.
  Agents that run on a provider key, such as OpenCode, OMP, Hermes and Pi, take it from here.
- **The accounts server cannot read it.** Everything in the vault is encrypted under a vault key
  the server never sees, as shared chats are sealed
  ([ADR 0011](./0011-shared-chats-are-sealed-and-relayed.md)). The vault key is wrapped once for
  each of the account's hosts, with the key each already has from joining. Devices never hold it:
  they ask a host to act. The server keeps only the wrapped copies and the encrypted entries.
- **A new host gets the vault when it is let in.** A host waiting for the key shows a code; the
  person pastes it on a host that holds the key, or approves the new host there. That host then
  trusts the new one, wraps the key for it and signs a vouch for it that the server keeps, with
  whom it trusts sealed for the new host and bound to the code. Removing a host from the account makes a new vault key and wraps it for those left.
- **Every host on the account uses every entry.** The account is the trust
  ([ADR 0018](./0018-the-account-is-the-trust.md)): a sign-in made on one host is taken in by
  each of the others, for every agent on it, with no step to allow a host. Signing out of a
  connector on any host removes its entry from the vault, and every host lets go of its copy.
- **Agents never hold a secret.** The core makes plugin calls itself, as it does now, and adds
  tokens to a sandboxed agent's traffic on its way out, so an agent can use a service but never
  read or leak its token. A secret the person types goes through a masked question that never
  reaches a transcript.
- **Each host keeps a local copy in its own secret store.** The Keychain on a Mac, private files
  elsewhere, as `sikemux-keychain` does today, refreshed when an entry changes.
- **One place refreshes each sign-in.** Some services hand out a new refresh token each time and
  void the old one, as Atlassian does, so two hosts refreshing the same sign-in lock each other
  out. The host that made the sign-in refreshes it and writes the new tokens back to the vault;
  the others only read. When that host leaves, another takes it over.
- **Hosts the person does not control get keys, not subscriptions.** A hosted sandbox can use
  the person's provider keys, billed to them. Subscription logins stay on the person's own
  machines ([ADR 0014](./0014-agents-run-on-hosts-and-every-client-is-a-way-in.md)).
- **Agent sign-ins stay out of it, and are made once per host.** An agent CLI's subscription
  login, such as Claude Code's, Codex's with a ChatGPT plan, Grok's or Gemini's, is never stored,
  copied or handed between hosts. Anthropic's terms say developers "may not collect, store, or
  intermediate Claude.ai credentials or session tokens — sign-in to a Claude account must complete
  through Anthropic's own flow", and the other vendors' logins are treated the same way. When a
  host needs one, Sikemux runs that host's own login, such as `claude /login` or
  `codex login --device-auth`, in a terminal shown on the device the person holds. The person
  finishes it on the vendor's page and types any code into the agent's own prompt; Sikemux carries
  the keystrokes as a terminal does and never reads or keeps the result. A long-lived token from
  `claude setup-token` is the person's to set on a machine themselves; Sikemux does not hold it.
- **Sign-ins a host already has move in when it joins.** The host that makes the vault, and each
  host that joins later, puts its connector sign-ins and database logins into the vault once.
  The host it came from refreshes it, and the others take it in. When two hosts hold the same identity
  on the same service, the newest token is kept and its host refreshes it; different identities
  become separate entries. AWS profiles stay in the AWS CLI's own files on each host.
- **A host with no account keeps its sign-ins in its own secret store**, as before the vault.
- **The server sees which plugin each entry is for, and nothing else of it.** An entry's label,
  such as the account it signs in as, is sealed with its tokens, its plugin settings and who may
  use it. The server keeps each entry's plugin, revision and the host that last wrote it, and the
  use log keeps the entry, its plugin, the host, the agent and the time, so the web app can show
  "GitHub, used by @Otter on mini" without the key.
- **A host signed in to the account gets the key from any host that holds it.** Signing in is
  the person letting it in ([ADR 0018](./0018-the-account-is-the-trust.md)), and it uses every
  entry from then on. The vault key is wrapped with each host's Ed25519 key taken as its
  X25519 key, and the recovery key is an X25519 key the hosts know only the public half of, so a
  host that replaces the vault key wraps the new one for it as well.
- **What holds against a server that turns hostile.** Someone who reads the server's data, or
  takes a copy of it, gets nothing of the vault: it keeps only sealed entries and wrapped keys.
  Each host keeps the recovery key it first saw the vault with and refuses a vault that names
  another, so the server cannot swap in a recovery key of its own. Each host also keeps the
  newest generation of the key it has read, every entry's revision and the last revision of each
  entry the vault lists as removed. A key older than that fails the round. An entry older than the
  host's copy, one the vault removed, or one the host holds that the vault leaves out without
  listing it as removed is left out for that round, its sign-in, marks and refresher kept, and the
  rest of the vault syncs, as an org's vault does; so a server glitch clears by itself. A sign-out
  of a left-out entry removes it once the vault lists it again. Only an entry that opens
  at the vault's generation moves its mark, a mark never goes down, and a host does not replace
  the key while the vault hands back an entry older than its copy: it skips the replacement that
  round and syncs the rest. A host still waiting for the key keeps only the generation from what it
  reads. A server can still show an older vault to a host that was away, or that has no mark for
  an entry yet, such as one just let in, and ask it to replace the key; each replacement reseals that host's older copies one revision up, until
  they pass the other hosts' marks and those hosts take an older copy in. Removed entries stay
  removed. This is still open. The server records each removal,
  whichever host made it, lists them with the vault, and refuses any write to a removed entry, so an
  entry's id never comes back. A host lets go of a sign-in only when the vault lists its entry as
  removed, or as no longer meant for this host; a lying server can still list an entry as removed,
  so the hosts let go of that sign-in, though it reads nothing. A host takes the first vault it
  reads after it starts keeping these marks as it stands. A host's copy of the key can carry the
  public key of the host that wrapped it, as an org's does, and a host takes a copy in that form
  only from itself or a host the vault lists as holding the key. Hosts read that form now but
  still wrap the key in the old one, which names no sealer, and take an old-form copy from anyone,
  so a stable host that reads only the old form keeps its vault. v0.6.3 is the first stable that
  reads the new form. Before hosts wrap in it, each must keep the key it opened, as it keeps an
  org's: it opens its copy again every round, so it would lose the vault once the host that wrapped
  that copy left the account. Then hosts replace an old-form key and take no other. The recovery
  wrap names no sealer and opens with the recovery key alone, so a server could seal a key of its
  own for it and a host recovering would take that key. This is accepted: a check against holders
  the server lists would stop none of that, and would fail when the host that sealed the wrap is
  gone, the case the recovery key is for. Even with the new form, the server can still hand over
  a key of its own: it can list a host key of its own among the hosts waiting to join, and the
  hosts wrap the vault key for every host the account lists, since nothing yet lets them tell a
  real one apart, so such a server could read the vault from then on. Once that key is listed as
  holding, it can name it among the holders, raise the generation and wrap a new key from it, and
  a host takes that key in place of its own. So hosts no longer trust the account's list. Each
  keeps, in its secret store, the hosts it trusts, by the same rules as an org's vault
  ([ADR 0026](./0026-an-org-has-a-vault-of-its-own.md)): itself, hosts the person let in on it,
  hosts a code let in, and hosts a vouch signed by one it trusts names. The first time, a host that
  held this vault's key before takes the holders of then as trusted, so hosts that held the key
  keep it across the update. A host wraps the key, when it hands it out and when it replaces it,
  only for hosts it trusts, and takes a wrap only from one it trusts. A server that lists a host
  key of its own gets nothing, and one that forges a vouch cannot sign it.
- **Mods' data is kept the same way.** Each host keeps every mod's documents in its own store and
  writes there first. The account holds the latest copy of each document, sealed under the vault
  key with its collection and id inside. Its id on the server is an HMAC of the mod, collection and
  id under a naming key of the mod's own, which is itself a sealed document of that mod, so ids
  outlast a new vault key. The server sees each mod's id and its documents' sizes and times. Hosts
  push changed documents compare-and-set, merge field by field by stamp when another host wrote
  first, and pull what changed since a counter when the account says mods changed. After the vault
  key is replaced, they reseal documents from their plain copies. The server cannot merge what it
  cannot read, so every merge happens on hosts and gives the same answer on each. Each
  account's copy is a file of its own on the host, so data that synced with one account is never
  shown under or sent to another; data made while signed out goes to the next account signed in.
  A server that answers with less than a host already read has lost its record, and hosts send
  theirs back; only a host away longer than removals are kept drops what the server no longer
  lists.
- **A mod's folder follows the account beside its data.** A listing of the folder's files, each by
  path and SHA-256, is one more of the mod's documents, with the listing it was made from; its
  small text files are documents named by their hash, and its other files are sealed by the host
  under a key derived from the mod's naming key and the file's hash, and kept by the server under
  an id derived the same way, in the stash's encrypted file store apart from the stash's items and
  room. A folder goes up only when it is whole and has stopped changing, and comes down into a
  folder beside the mod that is then swapped in. The listing is one field, so the newest whole
  folder wins; a host whose own copy lost, because it changed since it last matched the account
  or published a copy the winner was not made from, moves that copy to the Trash rather than
  deleting it. The mods folder is one per host, so the host keeps which account each folder
  follows and never publishes it to another. Approvals, pins and turning a mod off stay per host: what a mod may do is decided
  on the host it runs on, wherever it was written.
- **The host that refreshes a shared sign-in renews it ahead of time.** It seals each new access
  token into the entry before the old one runs out, and the other hosts use that token rather than
  refreshing. Whichever host writes a newer token for the same identity becomes the one that
  refreshes it.
- **The Agentic Vault's personal entries can move into the account's vault.** It is opt in per
  host. Each entry becomes one item, sealed whole under the vault key and bound to a random id,
  the key's generation and its revision, then padded to a power-of-two size from 1 to 32 KiB.
  The server sees only the id, that size, the revision and when it changed, never a title, field
  name or domain. A document is sealed under a key of its own, carried inside its item, and padded
  to a power of two from 64 KiB to 32 MiB. The account holds up to 100 MiB on Free and 1 GiB on
  Pro. Writes are compare-and-set on the revision. A host that changed an entry the account also
  changed keeps both apart as a conflict until the person picks one, and takes in only items
  that open under the current key at a revision newer than it last read. An entry marked local
  only, or kept for an org, never leaves the host.
- **Each host keeps the person's own vault in full or on demand.** A full host keeps the vault key
  in its keychain and a sealed copy of every entry and document on disk. An on-demand host, the
  default, holds the key in memory only, keeps nothing the account holds on disk, and reads a
  document from the account each time it is used. When the vault key is replaced, the host that
  replaces it reseals every item under the new key at the same revision, or the server refuses
  the replacement. Documents keep their own keys, so they are not resealed. Removing a host
  replaces the key, so the host it removed cannot open anything written after. That host drops
  its kept key and every entry it took from the account the next time it hears from the server.
  The uses it logged stay on the account.

## Consequences

- A host joined to the account can use the person's keys and plugin sign-ins at once, with
  nothing to set up again.
- Losing every host that holds the vault key loses the vault. Recovery needs a key the
  person keeps, shown once when the vault is made.
- A stolen device can ask a host to act with the vault's entries but never reads them, since it
  never holds the key; revoking it from any other device or the web app cuts it off.
- Every use of an entry is logged with the agent or device, the host and the time, and shows in
  the inbox and the web app.
- Each new host asks the person once per subscription agent it runs. Every host signed in to the
  same plan draws on the same quota, which Anthropic sizes for "ordinary, individual usage", so
  many hosts running agents all day should use provider keys instead.

## Alternatives considered

- **Keeping secrets per host, set up again on each.** Rejected: every new host would need the
  person at it before agents could work.
- **The accounts server holding secrets it can read.** Rejected: one breach of the server would
  expose every account's keys and sign-ins.
- **Copying agent CLI sign-ins between hosts.** Rejected: vendors forbid it, and a copied
  subscription login can be revoked for every host at once.
- **Keeping a `claude setup-token` token in the vault and setting it on every host.** Rejected:
  it is a session token Sikemux would store and pass on, which Anthropic's terms forbid. The
  person may still set one on their own machines.
- **Every host refreshing a shared sign-in itself.** Rejected: services that rotate refresh
  tokens void every copy but the last.
