# ADR 0030: Tailnet-only per-host lock

- Status: Accepted
- Decision date: 2026-12-25
- Amends: [ADR 0018](./0018-the-account-is-the-trust.md)

## Context

[ADR 0018](./0018-the-account-is-the-trust.md) trusts the Sikemux account's signed join ticket by
default and offers a per-host **Require approval for new devices** lock for hosts that refuse to
trust the accounts server alone.

Hosts that already sit on a personal Tailscale tailnet often want a second, independent boundary:
keep the host unreachable from the public internet and from `relay.sikemux.com`, and require every
joining or connecting device to prove membership in the same Tailscale user account before the host
answers. That way, even a stolen Sikemux account or compromised ticket signing key cannot reach a
locked host from outside the owner's tailnet.

## Decision

- **A per-host Tailnet-only lock, off by default.** Each host keeps a `tailnet_only` setting in its
  local `remote.json`, covered by the same secret-store tamper digest as `require_approval` and the
  paired-device list. Like **Require approval for new devices**, the setting lives only on the host
  and never on the accounts server; only the local owner can change it, and turning it off requires
  owner sign-off.
- **Listen on tailnet addresses alone.** While `tailnet_only` is on, the host binds its iroh QUIC
  endpoint exclusively to its local Tailscale interface IPs (`100.64.0.0/10` and
  `fd7a:115c:a1e0::/48`), disables iroh relay connections (`RelayMode::Disabled`), and skips LAN
  discovery broadcasting. If Tailscale disconnects or reports no local tailnet IP, the listener
  halts fail-closed rather than falling back to wildcard or relayed bindings.
- **Same-user Tailscale LocalAPI `whois` on top of the join ticket.** On every incoming connection
  (paired device, linked host, or new join), a host with `tailnet_only` on checks the peer's direct
  remote `ip:port` against Tailscale's LocalAPI `GET /localapi/v0/whois?addr=<ip:port>` and admits
  the connection only when:
  1. The peer arrived over a direct tailnet IP (never relayed),
  2. LocalAPI `whois` succeeds and returns a valid `Node.User` ID (matching `UserProfile.ID` when
     present), and
  3. That user ID equals this host's own `Self.UserID` from `GET /localapi/v0/status`.
  For new device and host joins, this check runs on top of the signed join ticket (and any
  `require_approval` gate). Any missing user ID, non-tailnet address, LocalAPI error, timeout, or
  user mismatch is rejected fail-closed.
- **Zero tailnet data to the Sikemux server and zero PII stored.** The host uses `Self.UserID` and
  `Node.User` strictly in memory for integer equality; emails, login names, and display names from
  LocalAPI are never persisted, logged, sent to `sikemux.com`, or exposed in views.
- **Orthogonal to `require_approval`.** A host may enable neither lock, either lock, or both. When
  both are enabled, a joining device must hold a valid join ticket, pass Tailscale same-user
  `whois`, and receive explicit owner approval.

## Consequences

- A host with `tailnet_only` enabled cannot be reached from the internet, through
  `relay.sikemux.com`, or from another user's Tailscale account even if that party holds a valid
  Sikemux join ticket.
- Clients (phones, desktop apps, and linked hosts) must be on the same Tailscale user's tailnet and
  have a remembered or discovered tailnet address for the host to connect.
- If Tailscale stops on a locked host, remote access stops cleanly until Tailscale returns and the
  host rebinds to its tailnet IP(s).
- Because `tailnet_only: false` is stripped by `Stored::trusted()`, existing hosts keep identical
  tamper-detection digests without migration; enabling `tailnet_only` seals the flag into the
  host's secret-store digest so disk tampering is detected on restart.

## Alternatives considered

- **Replace the join ticket with Tailscale `whois` alone.** Rejected: keeping the Sikemux join
  ticket and iroh key pinning preserves defense in depth across two independent trust roots
  (Tailscale tailnet + Sikemux account/host key) and avoids opening the host to unauthenticated
  processes on another device sharing the tailnet.
- **Check only source IP prefix (`100.64.0.0/10`) without LocalAPI `whois`.** Rejected: shared
  tailnets and tagged nodes share the same CGNAT range; only `whois` confirms the connecting socket
  belongs to the same Tailscale user.
- **Store `tailnet_only` on the accounts server.** Rejected for the same reason as ADR 0018's
  `require_approval`: the server that the lock guards against must not be able to disable it.
