use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use asset_host_core::Generated;
use mbr_imagegen::{CancellationToken, DynImageGenerator, GenerateError, GenerateRequest, ImageGenerator as _};
use tokio::time::{Instant, sleep};

use crate::Keeper;

const SIDES: std::ops::RangeInclusive<u32> = 256..=2048;
const STEP: u32 = 16;
const LONGEST_PROMPT: usize = 4000;
const LARGEST: u64 = 64 * 1024 * 1024;
/// Others who make pictures are done soon.
const LONGEST_QUEUE: Duration = Duration::from_secs(300);
/// Other programs can keep the GPU for hours, so there's little use in waiting.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// What picture to make.
#[derive(Debug, Clone)]
pub struct Wish {
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub seed: Option<u64>,
}

#[derive(Debug)]
pub struct Painting {
    pub bytes: Vec<u8>,
    pub generated: Generated,
}

/// Why there's no picture. The text is meant for the person.
#[derive(Debug, thiserror::Error)]
pub enum Unpainted {
    #[error("the prompt needs 1 to {LONGEST_PROMPT} characters")]
    Prompt,
    #[error("width and height go from {} to {}, in steps of {STEP}", SIDES.start(), SIDES.end())]
    Size,
    #[error("other pictures are being made on this computer, and that took more than 5 minutes. Try again later")]
    Queue,
    #[error(
        "another program is using the GPU: it holds {}. No picture was made. Try again when it's done",
        .0.display()
    )]
    GpuBusy(PathBuf),
    #[error(
        "the graphics card has only {free} MB of memory free, and a picture of this size needs about {needed} MB. Something else is \
         using it. Try a smaller picture, or try again when that's done"
    )]
    Memory { free: u64, needed: u64 },
    #[error("the picture generator isn't running, and this program was told not to start it, or can't start it there")]
    NotRunning,
    #[error("the picture generator can't start, because this isn't on the computer yet: {0}")]
    Missing(String),
    #[error("the picture generator didn't start: {0}")]
    Start(String),
    #[error(transparent)]
    Generator(GenerateError),
    #[error("couldn't take the turn for the GPU: {0}")]
    Turn(#[from] io::Error),
}

impl From<GenerateError> for Unpainted {
    fn from(e: GenerateError) -> Self {
        if matches!(e, GenerateError::Unreachable) { Self::NotRunning } else { Self::Generator(e) }
    }
}

/// Makes pictures on this computer.
#[derive(Clone)]
pub struct Painter {
    generator: DynImageGenerator,
    /// Locked while a picture is made, by every copy of this program that uses this generator. The
    /// generator's watchdog looks at it too: see `watchdog.sh`.
    turn: PathBuf,
    /// A file that other programs lock while they use the GPU for something heavy.
    shared: Option<PathBuf>,
    keeper: Option<Keeper>,
}

/// The right to use the generator. Its end counts as use, so the idle time begins there.
struct Turn(File);

impl Turn {
    fn mark(&self) {
        if let Err(e) = self.0.set_modified(SystemTime::now()) {
            tracing::warn!(error = %e, "the generator can't see that it's in use");
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.mark();
    }
}

impl Painter {
    pub fn new(generator: DynImageGenerator, turn: PathBuf) -> Self {
        Self { generator, turn, shared: None, keeper: None }
    }

    /// Takes turns with other programs that lock this file.
    #[must_use]
    pub fn sharing(mut self, lock: PathBuf) -> Self {
        self.shared = Some(lock);
        self
    }

    /// Starts the generator when it's off.
    #[must_use]
    pub fn kept_by(mut self, keeper: Keeper) -> Self {
        self.keeper = Some(keeper);
        self
    }

    pub async fn paint(&self, wish: &Wish) -> Result<Painting, Unpainted> {
        let prompt = wish.prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > LONGEST_PROMPT {
            return Err(Unpainted::Prompt);
        }
        if [wish.width, wish.height].iter().any(|s| !SIDES.contains(s) || s % STEP != 0) {
            return Err(Unpainted::Size);
        }
        if let Some(folder) = self.turn.parent() {
            crate::private_folder(folder)?;
        }
        let turn = Turn(locked(&self.turn, LONGEST_QUEUE).await?.ok_or(Unpainted::Queue)?);
        turn.mark();
        let _shared = match &self.shared {
            Some(path) => Some(locked(path, LONGEST_WAIT).await?.ok_or_else(|| Unpainted::GpuBusy(path.clone()))?),
            None => None,
        };
        match &self.keeper {
            Some(keeper) => keeper.ready(&self.generator, wish).await?,
            None => self.generator.health().await?,
        }
        let mut request = GenerateRequest::new(prompt, wish.width, wish.height, LARGEST);
        if let Some(seed) = wish.seed {
            request = request.with_seed(seed);
        }
        let picture = self.generator.generate(request, CancellationToken::new()).await?;
        Ok(Painting {
            bytes: picture.bytes.to_vec(),
            generated: Generated {
                generator: self.generator.describe().model_label,
                prompt: prompt.to_owned(),
                seed: picture.seed_used,
            },
        })
    }
}

/// The file with its lock, or nothing if others keep it for longer than this.
async fn locked(path: &Path, longest: Duration) -> io::Result<Option<File>> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    let end = Instant::now() + longest;
    loop {
        // Asking again and again can be cancelled, and blocking can't.
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < end => sleep(Duration::from_millis(250)).await,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}
