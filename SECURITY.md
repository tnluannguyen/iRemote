# Security Policy

## Supported Versions

Security fixes are applied to the latest release line on the default branch.

| Component | Supported |
| :--- | :---: |
| `iShine` (Windows Host) | Latest release |
| `iRemote` (Windows & Android Client) | Latest release |
| `iremote-id` (Self-Hosted Control Plane) | Latest release |

## Reporting a Vulnerability

Because `iRemote` / `iShine` is remote-access software that interacts with system input, networking, and authentication, **please do not report security vulnerabilities through public GitHub Issues or Discussions**.

Instead, please report them privately using **GitHub Private Vulnerability Reporting**:

1. Open the repository's **Security** tab on GitHub.
2. Click **Advisories** → **Report a vulnerability**.
3. Provide as much detail as possible:
   - Affected component and version (`iShine`, `iRemote` Desktop/Android, `iremote-id`, or deployment config).
   - Clear reproduction steps or proof-of-concept.
   - Potential impact and any suggested mitigation.

We will acknowledge receipt and work with you to verify and coordinate a fix before public disclosure.

## Security Hygiene for Bug Reports & Logs

When opening normal bug reports in **Issues**:
- **Never** post passwords, JWT tokens, TOTP secrets, `IREMOTE_JWT_SECRET`, `IREMOTE_RELAY_WEBHOOK_TOKEN`, or signing keystores (`.jks`, `keystore.properties`).
- **Redact** private server URLs, public IP addresses, and personal hostnames before attaching logs or screenshots.

## Deployment Hardening Reminders

If you self-host `iremote-id` and `iroh-relay`:
- Never expose Sunshine ports (`47984`–`48010`) or Standalone ports (`47995`/`47996`) to the public Internet.
- Block external access to `/internal/*` on your reverse proxy so only the internal Docker network can reach `/internal/verify-relay`.
- Enable 2FA TOTP (`--enable-totp`) when creating user accounts on `iremote-id`.
