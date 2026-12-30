use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::process::Command;

use crate::{Later, Runner, State};

/// Also what `make painter` starts, so both always run the same generator.
const COMPOSE: &str = include_str!("../../../painter/compose.yaml");
const FETCH: &str = include_str!("../../../painter/fetch-models.sh");
const WATCHDOG: &str = include_str!("watchdog.sh");
const LABEL: &str = "asset-host.generator";
const MODELS: [(&str, &str); 3] = [
    ("flux-2-klein-4b-Q8_0.gguf", "4.3 GB"),
    ("Qwen3-4B-Q8_0.gguf", "4.3 GB"),
    ("flux2-klein-vae.safetensors", "0.2 GB"),
];
const LONGEST: Duration = Duration::from_secs(60);

/// Runs the generator in a container on this computer, reachable from this computer only.
pub struct Docker {
    port: u16,
    models: PathBuf,
    /// The folder with the turn file, which is named after the port.
    turns: PathBuf,
    idle: Duration,
}

impl Docker {
    pub fn new(port: u16, models: PathBuf, turns: PathBuf, idle: Duration) -> Self {
        Self { port, models, turns, idle }
    }

    /// Downloads what's missing. Only for a person who asked for it.
    pub async fn fetch(&self) -> Result<(), String> {
        let steps: [(&str, &[&str]); 2] =
            [("sh", &["-c", FETCH, "fetch-models", path(&self.models)?]), ("docker", &["pull", image()])];
        for (program, args) in steps {
            let status = Command::new(program).args(args).status().await.map_err(|e| format!("{program}: {e}"))?;
            if !status.success() {
                return Err(format!("{program} didn't succeed"));
            }
        }
        Ok(())
    }

    fn name(&self) -> String {
        format!("asset-host-generator-{}", self.port)
    }

    fn run(&self) -> Result<Vec<String>, String> {
        let mut args: Vec<String> = ["run", "--detach", "--pull", "never", "--restart", "no", "--gpus", "1"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut set = |option: &str, value: String| args.extend([option.to_owned(), value]);
        set("--name", self.name());
        set("--label", format!("{LABEL}=true"));
        set("--publish", format!("127.0.0.1:{}:8080", self.port));
        set("--volume", format!("{}:/models:ro", path(&self.models)?));
        set("--volume", format!("{}:/turns:ro", path(&self.turns)?));
        set("--entrypoint", "/bin/sh".into());
        args.extend([image().to_owned(), "-c".into(), WATCHDOG.into(), "watchdog".into()]);
        args.extend([format!("/turns/{}", self.port), self.idle.as_secs().to_string(), "/sd-server".into()]);
        args.extend(options().map(str::to_owned));
        Ok(args)
    }
}

fn path(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| format!("{} can't be given to a program", path.display()))
}

fn image() -> &'static str {
    COMPOSE.lines().find_map(|l| l.trim().strip_prefix("image: ")).unwrap_or_default()
}

/// The generator's own options: the list under `command:`.
fn options() -> impl Iterator<Item = &'static str> {
    let list = COMPOSE.lines().skip_while(|l| l.trim() != "command:").skip(1);
    list.map_while(|l| l.trim().strip_prefix("- ")).map(|o| o.trim_matches('"'))
}

/// What a program wrote, or its complaint.
async fn ask(program: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(program);
    // Our own input is the conversation with the MCP client.
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let answer = match tokio::time::timeout(LONGEST, command.output()).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("{program} isn't installed")),
        Ok(Err(e)) => return Err(format!("{program}: {e}")),
        Err(_) => return Err(format!("{program} didn't answer")),
    };
    if answer.status.success() {
        return Ok(String::from_utf8_lossy(&answer.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&answer.stderr).trim().to_owned())
}

impl Runner for Docker {
    fn state(&self) -> Later<'_, Result<State, String>> {
        Box::pin(async move {
            let format = format!("{{{{index .Config.Labels \"{LABEL}\"}}}} {{{{.State.Running}}}}");
            match ask("docker", &["container", "inspect", "--format", &format, &self.name()]).await {
                Ok(said) => Ok(match said.trim() {
                    "true true" => State::Running,
                    "true false" => State::Stopped,
                    _ => State::Foreign,
                }),
                Err(e) if e.to_lowercase().contains("no such container") => Ok(State::Absent),
                Err(e) => Err(e),
            }
        })
    }

    fn missing(&self) -> Later<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            let mut missing: Vec<String> = MODELS
                .iter()
                .filter(|(file, _)| !self.models.join(file).is_file())
                .map(|(file, size)| format!("{file} ({size}) in {}", self.models.display()))
                .collect();
            match ask("docker", &["image", "inspect", "--format", "{{.Id}}", image()]).await {
                Ok(_) => {}
                Err(e) if e.to_lowercase().contains("no such image") => {
                    missing.push(format!("the container image {} (5.3 GB)", image()));
                }
                Err(e) => return Err(e),
            }
            if missing.is_empty() {
                return Ok(None);
            }
            Ok(Some(format!(
                "{}. If the person agrees to the download, they can run: asset-host-mcp --models '{}' fetch-generator. \
                 If they have the model files already, --models or ASSET_HOST_MODELS names their folder",
                missing.join(", "),
                self.models.display()
            )))
        })
    }

    fn start(&self) -> Later<'_, Result<(), String>> {
        Box::pin(async move {
            let args = self.run()?;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let Err(e) = ask("docker", &args).await else {
                return Ok(());
            };
            // Docker keeps a container that it couldn't start.
            drop(self.remove().await);
            Err(if e.contains("port is already allocated") || e.contains("address already in use") {
                format!("something else uses port {}. If that's a generator that's still loading, try again", self.port)
            } else {
                e
            })
        })
    }

    fn remove(&self) -> Later<'_, Result<(), String>> {
        Box::pin(async move {
            match self.state().await? {
                State::Running | State::Stopped => {
                    ask("docker", &["container", "rm", "--force", &self.name()]).await.map(drop)
                }
                State::Absent | State::Foreign => Ok(()),
            }
        })
    }

    fn last_words(&self) -> Later<'_, String> {
        Box::pin(async move {
            let name = self.name();
            let mut command = Command::new("docker");
            command.args(["logs", "--tail", "5", &name]).stdin(Stdio::null()).kill_on_drop(true);
            match tokio::time::timeout(LONGEST, command.output()).await {
                Ok(Ok(said)) => {
                    let said = [said.stdout, said.stderr].concat();
                    String::from_utf8_lossy(&said).trim().to_owned()
                }
                _ => format!("see `docker logs {name}`"),
            }
        })
    }

    fn free_memory(&self) -> Later<'_, Option<u64>> {
        Box::pin(async {
            let said = ask("nvidia-smi", &["--query-gpu=memory.free", "--format=csv,noheader,nounits"]).await.ok()?;
            said.lines().next()?.trim().parse().ok()
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn docker(models: &Path) -> Docker {
        Docker::new(8086, models.to_owned(), "/cache/turns".into(), Duration::from_secs(600))
    }

    #[test]
    fn the_container_is_private_and_never_restarts_or_downloads() {
        let args = docker(Path::new("/models-here")).run().unwrap();
        let has = |option: &str, value: &str| args.windows(2).any(|w| w == [option, value]);
        assert!(has("--publish", "127.0.0.1:8086:8080"));
        assert!(has("--restart", "no"));
        assert!(has("--pull", "never"));
        assert!(has("--volume", "/models-here:/models:ro"));
        assert!(has("--volume", "/cache/turns:/turns:ro"));
        assert!(has("/turns/8086", "600"));
        assert_eq!(args.iter().filter(|a| *a == "--publish").count(), 1);
    }

    #[test]
    fn it_runs_what_the_compose_file_runs() {
        assert!(image().contains("@sha256:"));
        let options: Vec<_> = options().collect();
        assert_eq!(options.first(), Some(&"--diffusion-model"));
        assert_eq!(options.last(), Some(&"off,diffusion=flash"));
        for (file, _) in MODELS {
            assert!(options.contains(&format!("/models/{file}").as_str()), "{file}");
            assert!(FETCH.contains(&format!(" {file} ")), "{file}");
        }
    }
}
