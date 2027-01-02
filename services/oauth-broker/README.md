# Cauldron OAuth broker

The broker handles Instapaper's OAuth 2 authorization-code callback on a stable
public HTTPS origin and hands the result back to the desktop application over
an opaque, single-use handoff. Instapaper access tokens are returned directly
to Cauldron over HTTPS and are never persisted by the broker.

## Protocol

The shared, versioned wire types live in `crates/auth-protocol` and are used by
both the desktop application and the broker.

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/v1/auth/start` | Validate the verifier challenge and create an authentication attempt |
| `GET` | `/v1/auth/authorize` | Consume the one-time browser launch, bind a browser session and redirect to Instapaper |
| `GET` | `/oauth/callback` | Validate state and browser session, then return the single-use desktop handoff |
| `POST` | `/v1/auth/redeem` | Validate the verifier and handoff, claim the attempt and exchange the authorization code |
| `GET` | `/healthz` | Health check |

An attempt exists for ten minutes. Each attempt is backed by one SQLite Durable
Object (`AuthAttempt`), so authorization state and redemption claims are
transactional. Only one redemption request can claim an attempt, and a failed
or ambiguous token exchange requires a fresh login attempt. An alarm removes
abandoned attempts when they expire.

Authentication responses are marked non-cacheable and carry
`Referrer-Policy: no-referrer`. The callback renders a manual **Open Cauldron**
link in addition to attempting to activate the registered desktop URI. The
browser session cookie binds the callback to the initiating attempt and carries
no Instapaper credentials.

## Instapaper application callbacks

The broker's client ID is the Instapaper application's consumer key. Its client
secret is stored only as the Worker secret `INSTAPAPER_CLIENT_SECRET`.

### Production

- Application: approved Instapaper application with a non-owner user audience.
- Registered callback URI: `https://cauldron-auth.dottorblaster.it/oauth/callback`
- Broker origin variable: `BROKER_PUBLIC_ORIGIN=https://cauldron-auth.dottorblaster.it`
- Stable desktop handoff: `it.dottorblaster.cauldron://oauth/complete?handoff=...`
- Development desktop handoff: `it.dottorblaster.cauldron.devel://oauth/complete?handoff=...`
- Configuration: `wrangler.toml`

### Development

Use a separate Owner Only Instapaper application for local work. Local HTTP
callbacks are only accepted for Owner Only applications.

- Registered callback URI: `http://localhost:8787/oauth/callback`
- Broker origin variable: `BROKER_PUBLIC_ORIGIN=http://localhost:8787`
- Configuration: `wrangler.dev.toml`
- Local secrets: copy `.dev.vars.example` to `.dev.vars` and fill in the
  development client ID and secret; `.dev.vars` is ignored by git.

## Local development

Install the Rust `wasm32-unknown-unknown` target, `worker-build` and Wrangler.
From `services/oauth-broker`:

```shell
cp .dev.vars.example .dev.vars
npx wrangler dev --config wrangler.dev.toml
```

Desktop builds default to the deployed production broker. To point a local
desktop build at this broker instead, pass
`-Doauth_broker_url=http://localhost:8787` to `meson setup`.

The broker has its own `Cargo.toml` and `Cargo.lock` and is excluded from the
root Cargo workspace. Worker dependencies therefore never enter desktop
vendoring or Flatpak builds.

Run native protocol tests and a WASM compilation check with:

```shell
cargo test
cargo check --target wasm32-unknown-unknown
```

## Deployment

Deployment is owned by the Cauldron maintainer account that controls the
`dottorblaster.it` Cloudflare zone and the broker's Instapaper application.
Add another maintainer by granting access to the Cloudflare account and the
Instapaper application; do not share secret values.

From `services/oauth-broker`:

```shell
npx wrangler deploy --config wrangler.toml
npx wrangler secret put INSTAPAPER_CLIENT_SECRET --config wrangler.toml
```

Set `INSTAPAPER_CLIENT_ID` in `wrangler.toml` (or as a dashboard variable) to
the approved application's client ID before deployment. Confirm the deployed
origin matches the callback URI registered with Instapaper and keep the custom
domain on HTTPS. Verify `/healthz` and complete an Owner Only sign-in before
submitting a new application for review.

## Secret rotation

1. Coordinate with Instapaper before rotating the application secret.
2. Create or obtain the replacement secret without revoking the old one yet.
3. Deploy the new value with `wrangler secret put INSTAPAPER_CLIENT_SECRET --config wrangler.toml`.
4. Verify a fresh OAuth 2 sign-in and token exchange through production.
5. Revoke the previous secret with Instapaper only after verification succeeds.
6. Never put the secret in the repository, Flatpak manifest, desktop build
   options, release notes or logs. Existing users' OAuth 1 tokens continue to
   work as API v2 bearer tokens and do not depend on the broker.

## Rollback

Wrangler retains recent deployments. List them and roll back to the last known
good deployment from `services/oauth-broker`:

```shell
npx wrangler deployments list --config wrangler.toml
npx wrangler rollback <deployment-id> --config wrangler.toml
```

Rollback only affects new sign-ins and reconnections. Already authenticated
users do not contact the broker during normal API use. If a schema change is
ever introduced, add a new Durable Object migration rather than reusing an
existing tag; do not delete the `AuthAttempt` class while rollback support is
needed.

## Security notes

- The Instapaper client secret exists only in Worker Secrets and local ignored
  `.dev.vars`.
- Authorization codes live only in the pending Durable Object and are removed
  when the attempt is exchanged, fails or expires.
- Access tokens and user data from Instapaper are returned to Cauldron in the
  redemption response and are never written to Durable Object storage.
- Desktop redirect destinations are derived from the validated `build_profile`
  allowlist; arbitrary redirect URLs are never accepted.
- Public auth endpoints use the `AUTH_RATE_LIMITER` binding and return
  non-cacheable responses.
- Sensitive values (client secret, authorization codes, verifiers, access
  tokens and browser launch URLs) are not logged.
- Token exchange requests have a ten-second timeout and reject redirects.
