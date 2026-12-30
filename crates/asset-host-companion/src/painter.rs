use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::PathBuf,
    time::Duration,
};

use asset_host_core::Generated;
use mbr_imagegen::{CancellationToken, DynImageGenerator, GenerateError, GenerateRequest, ImageGenerator as _};
use tokio::time::{Instant, sleep};

const SIDES: std::ops::RangeInclusive<u32> = 256..=2048;
const STEP: u32 = 16;
const LONGEST_PROMPT: usize = 4000;
const LARGEST: u64 = 64 * 1024 * 1024;
const LONGEST_WAIT: Duration = Duration::from_secs(300);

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
    #[error("the GPU is in use by something else, and stayed so for 5 minutes. Try again later")]
    GpuBusy,
    #[error("the picture generator isn't running on this computer. Start it with `make painter`")]
    NotRunning,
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
    /// A file that programs lock while they use the GPU for something heavy.
    turns: Option<PathBuf>,
}

impl Painter {
    pub fn new(generator: DynImageGenerator, turns: Option<PathBuf>) -> Self {
        Self { generator, turns }
    }

    pub async fn paint(&self, wish: &Wish) -> Result<Painting, Unpainted> {
        let prompt = wish.prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > LONGEST_PROMPT {
            return Err(Unpainted::Prompt);
        }
        if [wish.width, wish.height].iter().any(|s| !SIDES.contains(s) || s % STEP != 0) {
            return Err(Unpainted::Size);
        }
        self.generator.health().await?;
        let _turn = self.turn().await?;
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

    /// Others may hold the lock for long, so this asks again and again instead of blocking.
    async fn turn(&self) -> Result<Option<File>, Unpainted> {
        let Some(path) = &self.turns else {
            return Ok(None);
        };
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
        let end = Instant::now() + LONGEST_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) if Instant::now() < end => sleep(Duration::from_secs(1)).await,
                Err(TryLockError::WouldBlock) => return Err(Unpainted::GpuBusy),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
    }
}
