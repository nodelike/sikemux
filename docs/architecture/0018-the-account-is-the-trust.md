# ADR 0018: The account is the trust

- Status: Accepted
- Decision date: 2026-10-21
- Amended: 2026-11-25, so the lock also covers the links this host makes and the vault keys it
  seals, not only what asks it; and so each host keeps its own record of who it lets in
- Amended: 2026-12-25, adding an optional per-host Tailnet-only lock enforced via tailnet-only
  listening and Tailscale LocalAPI `whois` same-user checks ([ADR 0030](./0030-tailnet-only-host-lock.md))

## Context

A host lets a device in only when its owner allows it
([ADR 0007](./0007-remote-access-over-iroh.md), [ADR 0009](./0009-accounts-and-backend.md)), and
two hosts work for each other only once the owner allows the link
([ADR 0013](./0013-hosts-link-to-run-agents-for-each-other.md)). The account only suggests; the
host decides. That way a stolen account or a broken-into accounts server can ask to be let in but
cannot get in.

In use, that rule costs every person, every time, on every host. Adding a Linux server and opening
it from the desktop app took four steps: sign the server in, link the laptop to it from the
server's terminal, turn on a switch to show it in the app, then allow the same laptop a second
time from a phone, three taps deep, before the request expired. The person had already proved who
they were by signing both in to the same account.

Products people trust with remote shells mostly make the other choice. Tailscale puts a machine
on the network once it signs in to the account, and offers Tailnet Lock, where trusted devices
must sign each new one, to those who want it. VS Code's remote tunnels and GitHub Codespaces open
for whoever is signed in to the GitHub account.

## Decision

- **Signing in is enough.** A device or host signed in to the account is trusted by every host
  on that account, with full access, as the person. A host shows up in every app on the account
  as soon as it signs in, and every host on the account is linked to every other. There is no
  pairing, no link to allow, and no switch to show a host in the app.
- **The join ticket is the proof.** Devices and hosts still join with the account's signed join
  ticket of ADR 0009, and the host still checks it itself: the signature, the expiry, the key it
  names and that the account is its owner's. A valid ticket now lets the device straight in
  instead of asking.
- **The account guards the door.** Signing a new device or host in to the account takes a code
  sent to the account's email, a provider's sign-in, or approval at app.sikemux.com. Every device
  the person already has hears "New device: nodelike's MacBook Pro", with a **Remove** that
  revokes it on every host at once, as removing a device already does.
- **Each host tells for itself.** A host writes down every device and host it lets in, and says
  "New device" in its own apps before it answers, so neither rests on the accounts server. It
  passes the record to the hosts linked to it. Unpairing marks the record as left; it stays under
  **Let in before** in Settings, Devices. A host signing in notes who the account lists already;
  the first of them to come is told of in one notice naming them all, and any other key gets its
  own.
- **A lock for those who want the old rule.** Each host keeps a **Require approval for new
  devices** setting, off by default. While it is on, the host asks before letting a device in as
  ADR 0009 described, and the request reaches the person as a notification and a card on every
  device acting as them, and waits ten minutes for an answer. The setting lives on the host, not
  the account, and only the person changes it, so a broken-into server cannot turn it off.
  It asks one thing everywhere: has the person let this key in? Until they have, a locked host
  takes no join from the key, makes no link to a host the account lists, and seals no vault key
  for it. It asks them itself about a host the account newly lists, at most once a day for each
  and four at a time, and after a no it does not ask by itself again. Their yes is kept on the
  host, beside its links, and goes when the host is removed or this one leaves the account. Hosts
  already linked when the lock goes on count as let in. The lock is each host's own: a vault key
  can still reach a new host from another host on the account that has no lock. An org's vault
  takes no notice of it and always asks
  ([ADR 0026](./0026-an-org-has-a-vault-of-its-own.md)).
- **Hosts are one group in the rail.** The rail's SSH group becomes Hosts: this host, every host
  on the account, and each SSH host while the person has it open, one row each, with its state,
  and the account's host matched to its SSH entry when one installed the other. Any host in
  `~/.ssh/config` is opened from the group's picker, as before.
- **The person is always on one host, and in one project.** The Hosts group has its own chosen
  row, this host by default, beside the chosen project; choosing one never unchooses the other.
  The tab rail keeps its scopes, the project and all projects, and lists what runs on the chosen
  host. New chats and terminals start on the chosen host, and the new-item menu, which keeps three
  rows, names it when it is not this host. A row's menu starts a chat or terminal there, through
  the core on a Sikemux host and over SSH on any other, opens its files, renames or removes it. An
  SSH host's menu offers **Install Sikemux here**, which runs the installer over that SSH
  connection and signs the host in to the account by itself.
- **An agent uses the sign-ins of the host it runs on, whoever started or messaged it.** ADR 0013
  refused plugin calls and the browser to any agent that an agent on another host had started or
  messaged, and to every lead above it, until the person allowed that host. That rule goes: the
  person's hosts are one place to them, and a lead that hears from its worker on a server keeps
  its tools. The same goes for the account vault: every host on the account uses every sign-in
  in it, with no step to allow a host ([ADR 0016](./0016-the-account-vault.md)).
- **What stays separate.** A device signed in to another account still asks the owner, and can be
  limited to watching. The vault stays sealed from the server
  ([ADR 0016](./0016-the-account-vault.md)), and agent CLIs still sign in on each host.

## Consequences

- Anyone who gets into the person's Sikemux account, or into the accounts server, can run
  commands on every host on that account. That is the trade this decision makes, the same one
  Tailscale and VS Code tunnels make. The lock is the answer for a host that cannot accept it.
- The accounts server's ticket signing key is now as sensitive as a key to every host. It must be
  kept apart from the API's other secrets, rotated on any suspicion, and hosts must accept a new
  one without being signed in again. Whoever holds it can join any host at full access without
  asking; **Require approval for new devices** stops it. The record and notice only detect: a
  device with full access can edit that host's own record, and a host with no app open and no
  linked host has nobody to tell.
- `sikemux pair`, the link prompt, the app's link step, "Show … in this app" and the new-item
  menu's rows for each host go away. A headless host is set up by `sikemux login` alone.
- Hosts link to every other host on the account automatically, so an agent on any host can start
  workers on all of them, and a worker on a host uses that host's sign-ins.
- An agent steered by what it read, a poisoned issue or web page, can act as the person with the
  sign-ins of the host it runs on, wherever the text came from. ADR 0013's rule never caught that:
  an agent on this host reading the same page kept every sign-in. Guarding against it is the
  sandboxes' job ([ADR 0014](./0014-agents-run-on-hosts-and-every-client-is-a-way-in.md)), not the
  host an agent's message came from.
- Settings, Devices lists the account's hosts and devices with what they are doing, and removing
  one from there revokes it everywhere.

## Alternatives considered

- **Keep the host's approval, but deliver it better.** Requests as notifications that wait, and
  one approval covering both a Mac's link and its app. Rejected as the default: it still asks the
  person to prove twice what signing in already proved. It remains as the lock.
- **Trust the device that entered the host's sign-in code, and ask for every other.** Rejected:
  the person's next device and every new host still meet the old prompts.
- **Keep refusing sign-ins to agents reached from another host.** Rejected: it stripped a lead of
  its browser and plugins the first time its own worker on a server reported back, and guarded
  only against text that crossed a host, not the same text read here.
- **The lock as an account setting.** Rejected: the server that the lock guards against could
  turn it off.
