# Hosting it yourself

You need a computer with Docker, an S3 bucket, an OIDC provider (Keycloak, Authentik, Zitadel and so
on) and a domain with https in front. The server itself speaks plain http on port 8080 and needs no
graphics card.

## 1. The bucket

Create a private bucket, and a key that may read, write and delete objects in it. People never talk to
the bucket: the server passes the files on. Files are stored under `images/`.

Nothing is ever deleted by age. If you want that, set a lifecycle rule on the bucket; the server
notices that a file is gone.

## 2. The sign-in provider

Create a confidential client (one with a secret):

- standard (authorization code) flow, with PKCE S256 if it asks
- redirect address: `https://assets.example.org/auth/callback`

If strangers can make an account at your provider, also create a role for those who may upload, and make
sure that it's in the ID token. In Keycloak, realm roles need the "realm roles" mapper of the client's
scope to have "Add to ID token" switched on.

## 3. Settings

Put these into `.env` beside `compose.yaml`:

```sh
PUBLIC_ORIGIN=https://assets.example.org
POSTGRES_PASSWORD=          # letters and digits: it becomes part of an address

OIDC_ISSUER=https://auth.example.org/realms/home
OIDC_CLIENT_ID=asset-host
OIDC_CLIENT_SECRET=
OIDC_CLAIMS_PRESET=keycloak # leave out for other providers
OIDC_ROLE_REQUIRED=uploader # or ANYONE_MAY_UPLOAD=true

S3_ENDPOINT=https://s3.example.org
S3_REGION=us-east-1
S3_BUCKET=generated-assets
S3_ACCESS_KEY_ID=
S3_SECRET_ACCESS_KEY=
S3_PATH_STYLE=true          # for most servers other than AWS
```

The secrets can come from files instead: add `_FILE` to the name, for instance
`OIDC_CLIENT_SECRET_FILE=/run/secrets/oidc`.

| Setting | If not set | Meaning |
|---|---|---|
| `OIDC_ROLE_REQUIRED` | | The role that may sign in. The server won't start without this or the next one |
| `ANYONE_MAY_UPLOAD` | `false` | Everyone who can sign in at your provider may upload |
| `OIDC_ROLES_CLAIM` | by preset | Where the roles are in the ID token |
| `MAX_UPLOAD_MIB` | `50` | The largest file |
| `MAX_MEGAPIXELS` | `100` | The largest picture. Checking one takes 4 bytes of memory for each pixel |
| `CLIENT_IP_HEADER` | | The header with the caller's address, for instance `cf-connecting-ip` behind Cloudflare. Without it, everyone behind your proxy shares the limits on sign-in attempts. Only set it if all requests come through that proxy |
| `DATABASE_URL` | set in `compose.yaml` | Your own Postgres. The user has to own the database, because the server creates its tables |
| `ASSET_HOST_LOG` | `info` | How much to log |

## 4. Start it

```sh
docker compose up -d
```

This uses the published image. To stay on one build, set `ASSET_HOST_VERSION` in `.env` to one of the
`sha-…` tags on the [package page](https://github.com/mbround18/asset-host/pkgs/container/asset-host).
To update, run `docker compose pull` first. To build from the source instead, add `--build`.

Services don't start by themselves after a reboot unless you set `RESTART_POLICY=unless-stopped` in
`.env`. The server listens on `127.0.0.1:8080`; set `LISTEN` to change that. Point your proxy at it.

`/healthz` says whether the server runs, `/readyz` whether Postgres and the bucket can be reached.

Your proxy has to let uploads through that are as large as `MAX_UPLOAD_MIB`. Cloudflare's free plan
stops at 100 MB.

## 5. Try it

Open your address in a browser, then set up [the companion](companion.md).

## Good to know

- **Taking someone's access away:** without the role, a person can't sign in again, but programs that
  they connected before keep working until these are disconnected or unused for 90 days. To end it at
  once, delete that person's rows from the table `authz_grants`. Its
  `subject` is the provider's address, `#`, and the person's id there.
- **Back up** Postgres. It knows who owns what. The files stay readable without it, but nobody could
  manage them.
- **Caches** may keep a picture for a day after it's deleted. Clear your CDN's cache if it has to go
  now.
