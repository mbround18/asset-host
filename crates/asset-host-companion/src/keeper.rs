use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use mbr_imagegen::{DynImageGenerator, GenerateError, ImageGenerator as _};
use tokio::time::{Instant, sleep};

use crate::{Unpainted, Wish};

/// Reading the models from a slow disk takes a while the first time.
const LONGEST_START: Duration = Duration::from_secs(300);

/// What the card needs to have free, in MB. Measured with the models in ordinary memory: 5400 for
/// 1024x1024, and 13700 for 2048x2048.
fn memory_for(width: u32, height: u32) -> u64 {
    3000 + u64::from(width) * u64::from(height) * 3 / 1000
}

pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The generator's container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Absent,
    Running,
    Stopped,
    /// Something else has the name.
    Foreign,
}

/// What can run a picture generator that stops by itself when it's idle.
pub trait Runner: Send + Sync {
    fn state(&self) -> Later<'_, Result<State, String>>;
    /// What has to be downloaded first, if anything, and how. Never downloads it.
    fn missing(&self) -> Later<'_, Result<Option<String>, String>>;
    fn start(&self) -> Later<'_, Result<(), String>>;
    /// Removes the container, running or not, unless it's foreign.
    fn remove(&self) -> Later<'_, Result<(), String>>;
    /// The end of what the generator wrote.
    fn last_words(&self) -> Later<'_, String>;
    /// The free memory of the graphics card in MB, if that can be found out.
    fn free_memory(&self) -> Later<'_, Option<u64>>;
}

/// Starts the generator when a picture is wanted. Stopping isn't done here: the copy of this
/// program that started it can be long gone by then, so the container does that itself.
#[derive(Clone)]
pub struct Keeper {
    runner: Arc<dyn Runner>,
}

impl Keeper {
    pub fn new(runner: Arc<dyn Runner>) -> Self {
        Self { runner }
    }

    /// Makes sure that the generator answers. Only call this while holding the turn: then nobody
    /// else starts one, and the idle one can't stop.
    pub(crate) async fn ready(&self, generator: &DynImageGenerator, wish: &Wish) -> Result<(), Unpainted> {
        match generator.health().await {
            Ok(()) => {
                // One that the person started looks after its own memory.
                if self.runner.state().await == Ok(State::Running) {
                    self.memory(wish).await?;
                }
                return Ok(());
            }
            Err(GenerateError::Unreachable) => {}
            Err(e) => return Err(Unpainted::Generator(e)),
        }
        let left = self.runner.state().await.map_err(Unpainted::Start)?;
        if left == State::Foreign {
            return Err(Unpainted::Start("a container that this program didn't start has the name it needs".into()));
        }
        if let Some(missing) = self.runner.missing().await.map_err(Unpainted::Start)? {
            return Err(Unpainted::Missing(missing));
        }
        self.memory(wish).await?;
        if left != State::Absent {
            self.runner.remove().await.map_err(Unpainted::Start)?;
        }
        tracing::info!("starting the picture generator");
        self.runner.start().await.map_err(Unpainted::Start)?;
        let end = Instant::now() + LONGEST_START;
        while Instant::now() < end {
            sleep(Duration::from_millis(500)).await;
            if generator.health().await.is_ok() {
                return Ok(());
            }
            if self.runner.state().await.is_ok_and(|s| s != State::Running) {
                return Err(Unpainted::Start(format!("it stopped at once: {}", self.runner.last_words().await)));
            }
        }
        let said = self.runner.last_words().await;
        if let Err(e) = self.runner.remove().await {
            tracing::warn!(error = %e, "the generator that didn't answer is still there");
        }
        Err(Unpainted::Start(format!("it didn't answer within {} minutes: {said}", LONGEST_START.as_secs() / 60)))
    }

    async fn memory(&self, wish: &Wish) -> Result<(), Unpainted> {
        let needed = memory_for(wish.width, wish.height);
        match self.runner.free_memory().await {
            Some(free) if free < needed => Err(Unpainted::Memory { free, needed }),
            _ => Ok(()),
        }
    }
}
