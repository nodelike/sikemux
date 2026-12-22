# Security Policy

## Supported Versions

Security fixes are provided for the following releases of Sikemux:

| Version | Supported |
| ------- | --------- |
| Latest stable release (`0.6.x`) | Yes |
| Current nightly builds on `main` | Yes |
| Older releases | No |

## Reporting a Vulnerability

Please do **not** open a public GitHub issue, discussion, or pull request for security vulnerabilities.

Report vulnerabilities privately through either channel:

1. **GitHub Private Vulnerability Reporting (preferred):** [Open a security advisory](https://github.com/nodelike/sikemux/security/advisories/new)
2. **Email:** `kishore.sensei@gmail.com`

When reporting, please include:

- Affected version, commit hash, and platform (macOS, Linux, Windows, iOS, or Android)
- Clear reproduction steps or a minimal proof of concept
- Expected security boundary and observed impact

## Scope

Security reports are especially welcome for the following components:

- **Local daemon and IPC:** `sikemux-core` background daemon, local socket/IPC authentication, and peer verification
- **Encrypted Vault (blind-fill):** AES-256-GCM local secret storage, 1Password `op://` resolution, approval gates, and preventing raw secret exposure to agents
- **MCP sandboxing and browser isolation:** tool permission boundaries, per-server trust levels (Read-Only, Confirm Writes, Trusted), and built-in WebKit browser profile separation
- **End-to-end encrypted mesh:** `iroh` QUIC peer-to-peer transport, device/host pairing, and teammate trust handshakes
- **Desktop and mobile clients:** native Rust/GPUI desktop app (`app/`) and native iOS/Android companion apps (`mobile/`)

## Response and Disclosure Process

- **Acknowledgment:** We will acknowledge receipt of your report within 72 hours.
- **Triage and remediation:** We will investigate, confirm severity, and work on a fix while keeping you updated on progress.
- **Coordinated disclosure:** Please allow us to coordinate a fix and disclosure timeline with you before publishing any public details or advisory.

## Build Provenance and Code Signing

For details on release builds, signing roles, and verification, see our [Code signing policy](https://sikemux.com/code-signing-policy).
