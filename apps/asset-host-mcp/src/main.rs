//! The companion as a program: an MCP server on stdin and stdout, or `sign-in` in a terminal.

use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use asset_host_client::Client;
use asset_host_companion::{Companion, Docker, Drafts, Keeper, Painter};
use clap::{Parser, Subcommand};
use mbr_imagegen::{DynImageGenerator, SdServer};
use mbr_mcp_core::bootstrap::serve_stdio;
use url::Url;

mbr_mcp_core::common_cli!(prefix = "ASSET_HOST_MCP");

/// Uploads pictures from this computer to an asset host, and makes new ones on its GPU
#[derive(Parser)]
#[command(name = "asset-host-mcp", version, about, subcommand_negates_reqs = true)]
struct Cli {
    #[command(flatten)]
    common: CommonCli,
    /// The asset host, for instance https://assets.example.org
    #[arg(long, env = "ASSET_HOST_URL", value_name = "URL", required = true)]
    host: Option<Url>,
    /// Where the sign-in is kept [default: asset-host in your configuration folder]
    #[arg(long, env = "ASSET_HOST_FOLDER", value_name = "DIR")]
    folder: Option<PathBuf>,
    /// The picture generator: an sd-server of stable-diffusion.cpp. One at http://127.0.0.1 or http://localhost is
    /// started when it's needed, and stopped when it's idle
    #[arg(long, env = "ASSET_HOST_GENERATOR_URL", value_name = "URL", default_value = "http://127.0.0.1:8086")]
    generator: Url,
    /// What the generator's model is called, as noted with each picture
    #[arg(long, env = "ASSET_HOST_GENERATOR_NAME", value_name = "NAME", default_value = "FLUX.2 klein 4B")]
    generator_name: String,
    /// The folder with the generator's models [default: asset-host/models in your cache folder]
    #[arg(long, env = "ASSET_HOST_MODELS", value_name = "DIR")]
    models: Option<PathBuf>,
    /// How long a generator that this program started stays on without work
    #[arg(long, env = "ASSET_HOST_GENERATOR_IDLE_SECONDS", value_name = "SECONDS", default_value_t = 600)]
    idle_seconds: u32,
    /// Never start the generator
    #[arg(long, env = "ASSET_HOST_GENERATOR_NO_START")]
    no_start: bool,
    /// A file that your programs lock while they use the GPU. Pictures wait for it for a short while
    #[arg(long, env = "ASSET_HOST_GPU_LOCK", value_name = "FILE")]
    gpu_lock: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in from a terminal, then exit
    SignIn,
    /// Download the picture generator and its models, about 14 GB, then exit
    FetchGenerator,
}

/// The first of these variables that names a folder.
fn folder(names: &[&str], in_home: &str) -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = names.iter().find_map(|n| set(n)).or_else(|| Some(set("HOME")?.join(in_home)))?;
    Some(base.join("asset-host"))
}

/// The port of a generator that a container on this computer can stand in for.
fn local_port(generator: &Url) -> Option<u16> {
    let here = matches!(generator.host_str(), Some("127.0.0.1" | "localhost"));
    (here && generator.scheme() == "http" && generator.path() == "/").then(|| generator.port_or_known_default())?
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let cache = folder(&["XDG_CACHE_HOME", "LOCALAPPDATA"], ".cache").ok_or("set HOME or XDG_CACHE_HOME")?;
    // Every copy of this program has to find the same files, whatever folder it runs in.
    let turns = cache.join("turns");
    let models = std::path::absolute(cli.models.unwrap_or_else(|| cache.join("models")))?;
    let port = local_port(&cli.generator);
    let docker = port.map(|p| Docker::new(p, models, turns.clone(), Duration::from_secs(u64::from(cli.idle_seconds))));
    if let Some(Command::FetchGenerator) = cli.command {
        docker.ok_or("only a generator on this computer can be downloaded")?.fetch().await?;
        println!("The picture generator is ready.");
        return Ok(());
    }

    let host = cli.host.ok_or("name the asset host with --host")?;
    let kept = cli.folder.or_else(|| folder(&["XDG_CONFIG_HOME", "APPDATA"], ".config"));
    let client = Client::new(&host, kept.ok_or("say where to keep the sign-in with --folder")?)?;
    if let Some(Command::SignIn) = cli.command {
        let sign_in = client.sign_in().await?;
        println!("Open this address in a browser on this computer:\n{}", sign_in.url());
        sign_in.finish().await?;
        println!("You're signed in.");
        return Ok(());
    }

    let turn = turns.join(match port {
        Some(port) => port.to_string(),
        None => {
            let port = cli.generator.port_or_known_default().unwrap_or_default();
            format!("{}-{port}", cli.generator.host_str().unwrap_or("elsewhere").replace(':', "-"))
        }
    });
    let generator = DynImageGenerator::new(SdServer::new(cli.generator, cli.generator_name)?);
    let mut painter = Painter::new(generator, turn);
    if let Some(lock) = cli.gpu_lock {
        painter = painter.sharing(lock);
    }
    if let Some(docker) = docker.filter(|_| !cli.no_start) {
        painter = painter.kept_by(Keeper::new(Arc::new(docker)));
    }
    let companion = Companion::new(client, painter, Drafts::new(cache.join("drafts")), cli.common.read_only);
    Ok(serve_stdio(companion, &cli.common).await?)
}
