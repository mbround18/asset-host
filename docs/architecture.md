# asset-host: architecture

Settled on 2026-12-29. The decisions are at the end.

## Shape

```
 your computer                                   the host (assets.boop.ninja)
┌───────────────────────────────┐               ┌──────────────────────────────────┐
│ Claude ──stdio── companion MCP│  HTTPS+token  │ POST /api/assets   signed in     │
│          upload(path)         ├──────────────►│ /mcp               signed in     │──► S3 bucket
│          generate(prompt)     │               │ PUT  /u/<ticket>   single use    │    (private)
│            └─ your GPU        │               │ GET  /images/UUID.ext   public   │──► Postgres
└───────────────────────────────┘               └──────────────────────────────────┘
 claude.ai, other MCP clients ── /mcp ──────────►        ▲ Foundry, Discord, browsers
```

| Part | What it does |
|---|---|
| `crates/asset-host-core` | Kinds, ids, file checks, metadata stripping, ownership rules. No HTTP, S3 or SQL. |
| `crates/asset-host-client` | Signs in and uploads. Used by the companion, and by any later worker or CLI. |
| `crates/asset-host-companion` | The companion's tools, and the painter that holds the GPU rules. |
| `crates/asset-host-server` | Public reads, upload API, remote MCP, sign-in. |
| `crates/asset-host-testkit` | A whole host with disposable Postgres and S3, for tests. |
| `apps/asset-host` | Starts the server. Needs no GPU. |
| `apps/asset-host-mcp` | The companion: a local MCP server. |

There is no web interface apart from the page that asks "allow this program?" at sign-in.

## Reused

| From `mbround18-shared` v0.6.7 | For |
|---|---|
| `mbr-blob-core`, `mbr-blob-s3` | Storage. Reads by byte range already exist, which video needs. |
| `mbr-auth-server` | Signs MCP clients in, with permissions per tool |
| `mbr-auth-providers`, `mbr-auth-axum` | Signs the person in at any OIDC provider |
| `mbr-mcp-core`, `mbr-mcp-http` | Both MCP servers |
| `mbr-imagegen` | Generation |
| `mbr-server`, `mbr-config`, `mbr-health`, `mbr-telemetry` | The usual service parts |

ThunderForge already draws through `mbr-imagegen`, so both projects use the same generators.
Its worker loop (a home computer asks a server for jobs) is tied to its own job format. If we
want that here, the loop belongs in the shared library, as a proposal.

## Uploading

1. The companion reads the file from disk and sends it to `POST /api/assets`. The bytes never
   pass through a model's context.
2. The server stops reading at the size limit, decides the type from the bytes, and refuses
   anything but png, jpeg and webp. It checks the pixel count before decoding, then decodes to
   prove that the file is a picture.
3. It removes EXIF (location included), XMP, comments and trailing data without recompressing.
   The colour profile and the orientation stay.
4. It stores the file under a random UUID and answers with the public address.

A client without the companion calls `create_upload` on the remote MCP and gets an address that
works once, for 10 minutes, with the same checks.

Defaults, all configurable: 50 MB and 100 megapixels, enough for an 8192 × 8192 map.

## Reading

`GET /images/UUID.ext` needs no sign-in. The server streams from the private bucket. The key in
the bucket is the same as the address, so reading needs no database, and storage-side retention
rules can go by kind (`images/`, `videos/`). Any site may load the files, and browsers may not
guess another type. There is no public listing.

Files may be cached for one day. A file that is deleted, or expires in storage, can therefore
stay visible for up to a day in caches.

## Sign-in

- **Person:** the server sends them to the OIDC provider. It is an ordinary OIDC client, so the
  provider needs one client entry and nothing special for MCP.
- **Remote MCP:** the client finds the sign-in by itself, the person approves on our page, and the
  client gets a token for `/mcp` only.
- **Companion:** the same flow through the browser, once. The token renews itself and is stored
  in a file that only you can read.
- **Permissions:** `assets:read` (list mine) and `assets:write` (upload, change labels, delete).
- **Who may upload:** if the provider lets strangers register, a required role keeps them out.
  The server refuses to start until a role is set or "anyone who can sign in" is chosen.

## Tenants

Every asset row has a tenant, and every query for listing, changing or deleting takes the tenant
from the token, never from a parameter. Another tenant's asset answers "not found". Tests cover
each operation with two tenants.

## Data

Postgres holds assets (id, kind, tenant, uploader, size, dimensions, labels such as `portrait` or
`map`, and optionally how it was generated), sign-ins and grants. When storage expires a file, its
row is marked gone the next time it is listed.

## Generation

FLUX.2 klein draws, through stable-diffusion.cpp's `sd-server`, the way ThunderForge does. The
companion only knows the address of that server, so another model is a matter of settings. A compose
file in `painter/` runs one from model files on disk, which it can only read. It keeps the weights in
ordinary memory and moves them to the GPU while it draws.

The companion holds a lock file while it draws, so that several Claude sessions take turns. It starts
the generator when it's needed, and the container stops itself when it's idle (see
[CONTRIBUTING](../CONTRIBUTING.md#the-picture-generator)). Drafts stay on the computer until one is
chosen. The companion itself builds and uploads without an NVIDIA card.

## Video, later

A kind is one entry in the core: address prefix, allowed types, limits and a check. Video adds
`/videos/UUID.ext`, a check through `mbr-ffmpeg` and generation through `mbr-videogen`, with the
same tools. Two things to know: Cloudflare's free plan stops uploads at 100 MB, so large videos need
an upload in parts, and the LTX video model has licence terms that must be passed on to users.

## Decisions

| Choice | Decided |
|---|---|
| Where pictures are generated from | Sessions on your own computer first. A worker for claude.ai and the phone can come later. |
| Default generator | FLUX.2 klein |
| Who owns an asset | The person who uploaded it. Shared spaces can come later. |
| Deleting | Yes, permanent, one named asset at a time, after an explicit confirmation |
| Also | Postgres is required, Rust only, BSD 3-Clause |
