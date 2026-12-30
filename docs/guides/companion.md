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
| `generate_image` | Makes a picture from a description. As a draft, it's shown and stays on your computer. Otherwise it's uploaded at once |
| `upload_draft` | Uploads the draft you chose, with its description, seed and labels |
| `list_assets` | Lists your files, newest first |
| `set_labels` | Replaces the labels of a file |
| `delete_asset` | Deletes one file for good, after you've said yes. Copies in caches can stay for a day |
| `sign_in` | Signs you in |

The description and the seed of a made picture are kept with it. Only you can see them.

## Make pictures on your GPU

You need an NVIDIA card (tested with 24 GB) and Docker with the NVIDIA container toolkit. Download the
generator and its models once. That's about 14 GB, and it never happens without this command:

```sh
asset-host-mcp fetch-generator
```

If you have the model files already, name their folder with `--models` or `ASSET_HOST_MODELS`, in
your MCP client's settings too.

Then ask for a picture, from any project. For one good picture, Claude makes a few drafts, looks at
them, and uploads the best. Say so if you want to choose yourself.

**Drafts** need no sign-in, and nothing is uploaded until one is chosen. They're in
`~/.cache/asset-host/drafts`. An uploaded draft is removed from there. The others are removed after a
week, or when there are more than 100.

**The generator** starts when a picture is asked for. The first one can take a few minutes, because
the models are read from disk. It stops after 10 minutes without work, even if Claude is closed by
then. It's a container called `asset-host-generator-8086` that only your computer can reach. A
generator that you started yourself is used as it is, and never stopped.

If the card is busy, you get a message instead of a picture:

| Message | What to do |
|---|---|
| Other pictures are being made | Wait. Pictures are made one at a time |
| Too little memory is free | Close what uses the card, such as a game or another model, or ask for a smaller picture. 1024x1024 needs about 6 GB, and 2048x2048 about 16 GB |
| Another program is using the GPU | Wait for the program that holds the file from `--gpu-lock` |

## Settings

| Option | Variable | Meaning |
|---|---|---|
| `--host` | `ASSET_HOST_URL` | The asset host. Has to be https, except on your own computer |
| `--folder` | `ASSET_HOST_FOLDER` | Where the sign-in is kept. `~/.config/asset-host` if not set |
| `--generator` | `ASSET_HOST_GENERATOR_URL` | A stable-diffusion.cpp `sd-server`. `http://127.0.0.1:8086` if not set. Only one on your own computer is started for you |
| `--generator-name` | `ASSET_HOST_GENERATOR_NAME` | What to note as the generator, if you use another model |
| `--models` | `ASSET_HOST_MODELS` | The folder with the model files. `~/.cache/asset-host/models` if not set |
| `--idle-seconds` | `ASSET_HOST_GENERATOR_IDLE_SECONDS` | How long the generator stays on without work. 600 if not set |
| `--no-start` | `ASSET_HOST_GENERATOR_NO_START` | Never start the generator |
| `--gpu-lock` | `ASSET_HOST_GPU_LOCK` | A file to lock while making a picture, so that programs using the same file take turns. Not set by default |
| `--read-only` | `ASSET_HOST_MCP_READ_ONLY` | Only listing and signing in work |

## Without the companion

Clients that can only use remote MCP servers, such as claude.ai, can add
`https://assets.example.org/mcp`. They can list, label and delete, and get an address that takes one
upload within 10 minutes. They can't read your disk or use your GPU.
