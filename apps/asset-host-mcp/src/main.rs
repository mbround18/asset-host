//! The companion as a program: an MCP server on stdin and stdout, or `sign-in` in a terminal.

use std::{error::Error, path::PathBuf};

use asset_host_client::Client;
use asset_host_companion::{Companion, Painter};
use clap::{Parser, Subcommand};
use mbr_imagegen::{DynImageGenerator, SdServer};
use mbr_mcp_core::bootstrap::serve_stdio;
use url::Url;

mbr_mcp_core::common_cli!(prefix = "ASSET_HOST_MCP");

/// Uploads pictures from this computer to an asset host, and makes new ones on its GPU
#[derive(Parser)]
#[command(name = "asset-host-mcp", version, about)]
struct Cli {
    #[command(flatten)]
    common: CommonCli,
    /// The asset host, for instance https://assets.example.org
    #[arg(long, env = "ASSET_HOST_URL", value_name = "URL")]
    host: Url,
    /// Where the sign-in is kept [default: asset-host in your configuration folder]
    #[arg(long, env = "ASSET_HOST_FOLDER", value_name = "DIR")]
    folder: Option<PathBuf>,
    /// The picture generator: a running sd-server of stable-diffusion.cpp
    #[arg(long, env = "ASSET_HOST_GENERATOR_URL", value_name = "URL", default_value = "http://127.0.0.1:8086")]
    generator: Url,
    /// What the generator's model is called, as noted with each picture
    #[arg(long, env = "ASSET_HOST_GENERATOR_NAME", value_name = "NAME", default_value = "FLUX.2 klein 4B")]
    generator_name: String,
    /// A file that your programs lock while they use the GPU. Pictures wait for it
    #[arg(long, env = "ASSET_HOST_GPU_LOCK", value_name = "FILE")]
    gpu_lock: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in from a terminal, then exit
    SignIn,
}

fn folder() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let settings = set("XDG_CONFIG_HOME").or_else(|| set("APPDATA")).or_else(|| Some(set("HOME")?.join(".config")))?;
    Some(settings.join("asset-host"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let folder = cli.folder.or_else(folder).ok_or("say where to keep the sign-in with --folder")?;
    let client = Client::new(&cli.host, folder)?;
    if let Some(Command::SignIn) = cli.command {
        let sign_in = client.sign_in().await?;
        println!("Open this address in a browser on this computer:\n{}", sign_in.url());
        sign_in.finish().await?;
        println!("You're signed in.");
        return Ok(());
    }
    let generator = DynImageGenerator::new(SdServer::new(cli.generator, cli.generator_name)?);
    let companion = Companion::new(client, Painter::new(generator, cli.gpu_lock), cli.common.read_only);
    Ok(serve_stdio(companion, &cli.common).await?)
}
