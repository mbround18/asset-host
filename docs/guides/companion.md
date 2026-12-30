# The companion

The companion is a small program on your own computer. It gives Claude (or another MCP client) tools
to upload pictures to an asset host and to make new ones on your graphics card.

**Everything you upload is public** to anyone who has its address. Nobody can list your files, but an
address can be passed on.

## Set it up

1. Build it. You need [Rust](https://rustup.rs) and git:

   ```sh
   cargo install --locked --path apps/asset-host-mcp
   ```

2. Add it to Claude Code, with the address of your host:

   ```sh
   claude mcp add asset-host --scope user -- asset-host-mcp --host https://assets.example.org
   ```

3. Ask Claude to sign you in. Open the address it gives you in a browser on the same computer, sign
   in, and allow the companion. In a terminal, this does the same:

   ```sh
   asset-host-mcp --host https://assets.example.org sign-in
   ```

The sign-in renews itself. It ends after 90 days without use, or when you disconnect the program at
`https://assets.example.org/connections`.

## What you can ask for

| Tool | What it does |
|---|---|
| `upload_image` | Uploads a png, jpeg or webp from your disk, with labels such as `portrait` or `map` |
| `generate_image` | Makes a picture from a description, and uploads it |
| `list_assets` | Lists your files, newest first |
| `set_labels` | Replaces the labels of a file |
| `delete_asset` | Deletes one file for good, after you've said yes. Copies in caches can stay for a day |
| `sign_in` | Signs you in |

The description and the seed of a made picture are kept with it. Only you can see them.

## Make pictures on your GPU

You need an NVIDIA card (tested with 24 GB), Docker with the NVIDIA container toolkit, and about 9 GB
for the models.

```sh
make painter-models   # once: downloads FLUX.2 klein 4B and checks it
make painter          # starts the generator, only reachable from this computer
make painter-stop     # gives the memory back
```

If you have the model files already, set `PAINTER_MODELS` to their folder.

## Settings

| Option | Variable | Meaning |
|---|---|---|
| `--host` | `ASSET_HOST_URL` | The asset host. Has to be https, except on your own computer |
| `--folder` | `ASSET_HOST_FOLDER` | Where the sign-in is kept. `~/.config/asset-host` if not set |
| `--generator` | `ASSET_HOST_GENERATOR_URL` | A stable-diffusion.cpp `sd-server`. `http://127.0.0.1:8086` if not set |
| `--generator-name` | `ASSET_HOST_GENERATOR_NAME` | What to note as the generator, if you use another model |
| `--gpu-lock` | `ASSET_HOST_GPU_LOCK` | A file to lock while making a picture, so that programs using the same file take turns |
| `--read-only` | `ASSET_HOST_MCP_READ_ONLY` | Only listing and signing in work |

## Without the companion

Clients that can only use remote MCP servers, such as claude.ai, can add
`https://assets.example.org/mcp`. They can list, label and delete, and get an address that takes one
upload within 10 minutes. They can't read your disk or use your GPU.
