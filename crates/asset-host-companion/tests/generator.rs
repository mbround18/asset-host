//! When the generator is started, shared and left alone. The generator and the containers are
//! stand-ins, and time is simulated.
#![allow(clippy::unwrap_used)]

use std::{
    fs::File,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use asset_host_companion::{Keeper, Later, Painter, Runner, State, Unpainted, Wish};
use mbr_imagegen::{
    CancellationToken, DynImageGenerator, GenerateError, GenerateRequest, GeneratedImage, GeneratorInfo,
    ImageGenerator, MemGenerator,
};
use tempfile::TempDir;
use tokio::time::Instant;

/// What's on the pretended computer.
#[derive(Default)]
struct Computer {
    answers: bool,
    container: Option<State>,
    missing: Option<String>,
    free: Option<u64>,
    /// When a started container begins to answer. Never, if there's nothing here.
    loads_in: Option<Duration>,
    dies: bool,
    ready_at: Option<Instant>,
    painting: usize,
    most_painting: usize,
    log: Vec<&'static str>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<Computer>>);

impl Fake {
    fn new(computer: Computer) -> Self {
        Self(Arc::new(Mutex::new(computer)))
    }

    fn log(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().log.clone()
    }
}

fn off() -> Computer {
    Computer { loads_in: Some(Duration::from_secs(20)), free: Some(20_000), ..Computer::default() }
}

impl ImageGenerator for Fake {
    fn describe(&self) -> GeneratorInfo {
        MemGenerator::new().describe()
    }

    async fn health(&self) -> Result<(), GenerateError> {
        let computer = self.0.lock().unwrap();
        let ready = computer.answers || computer.ready_at.is_some_and(|at| Instant::now() >= at);
        ready.then_some(()).ok_or(GenerateError::Unreachable)
    }

    async fn generate(&self, r: GenerateRequest, c: CancellationToken) -> Result<GeneratedImage, GenerateError> {
        self.health().await?;
        {
            let mut computer = self.0.lock().unwrap();
            computer.painting += 1;
            computer.most_painting = computer.most_painting.max(computer.painting);
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        self.0.lock().unwrap().painting -= 1;
        MemGenerator::new().generate(r, c).await
    }
}

impl Runner for Fake {
    fn state(&self) -> Later<'_, Result<State, String>> {
        let state = self.0.lock().unwrap().container.unwrap_or(State::Absent);
        Box::pin(async move { Ok(state) })
    }

    fn missing(&self) -> Later<'_, Result<Option<String>, String>> {
        let missing = self.0.lock().unwrap().missing.clone();
        Box::pin(async move { Ok(missing) })
    }

    fn start(&self) -> Later<'_, Result<(), String>> {
        let mut computer = self.0.lock().unwrap();
        computer.log.push("start");
        computer.container = Some(if computer.dies { State::Stopped } else { State::Running });
        computer.ready_at = computer.loads_in.map(|d| Instant::now() + d);
        Box::pin(async { Ok(()) })
    }

    fn remove(&self) -> Later<'_, Result<(), String>> {
        let mut computer = self.0.lock().unwrap();
        computer.log.push("remove");
        computer.container = None;
        computer.ready_at = None;
        Box::pin(async { Ok(()) })
    }

    fn last_words(&self) -> Later<'_, String> {
        Box::pin(async { "no CUDA device".to_owned() })
    }

    fn free_memory(&self) -> Later<'_, Option<u64>> {
        let free = self.0.lock().unwrap().free;
        Box::pin(async move { free })
    }
}

struct Desk {
    fake: Fake,
    folder: TempDir,
}

impl Desk {
    fn new(computer: Computer) -> Self {
        Self { fake: Fake::new(computer), folder: tempfile::tempdir().unwrap() }
    }

    fn turn(&self) -> PathBuf {
        self.folder.path().join("turns/8086")
    }

    /// Another copy of the companion on the same computer.
    fn painter(&self) -> Painter {
        Painter::new(DynImageGenerator::new(self.fake.clone()), self.turn())
            .kept_by(Keeper::new(Arc::new(self.fake.clone())))
    }

    async fn paint(&self) -> Result<(), Unpainted> {
        self.painter().paint(&fox()).await.map(drop)
    }

    async fn refused(&self) -> String {
        self.paint().await.unwrap_err().to_string()
    }
}

fn fox() -> Wish {
    Wish { prompt: "a fox".into(), width: 1024, height: 1024, seed: None }
}

#[tokio::test(start_paused = true)]
async fn a_generator_that_is_off_is_started_and_waited_for() {
    let desk = Desk::new(off());
    desk.paint().await.unwrap();
    desk.paint().await.unwrap();
    assert_eq!(desk.fake.log(), ["start"]);
}

#[tokio::test(start_paused = true)]
async fn copies_share_one_generator_and_take_turns() {
    let desk = Desk::new(off());
    let (a, b, c) = tokio::join!(desk.paint(), desk.paint(), desk.paint());
    a.and(b).and(c).unwrap();
    assert_eq!(desk.fake.log(), ["start"]);
    assert_eq!(desk.fake.0.lock().unwrap().most_painting, 1);
}

#[tokio::test(start_paused = true)]
async fn the_turn_is_held_while_painting_and_marked_as_used_after() {
    let desk = Desk::new(off());
    let painter = desk.painter();
    let wish = fox();
    let mut painting = Box::pin(painter.paint(&wish));
    assert!(tokio::time::timeout(Duration::from_secs(10), &mut painting).await.is_err());
    let file = File::open(desk.turn()).unwrap();
    assert!(file.try_lock().is_err(), "the watchdog could stop the generator now");
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    painting.await.unwrap();
    file.try_lock().unwrap();
    assert!(file.metadata().unwrap().modified().unwrap().elapsed().unwrap() < Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn one_started_by_hand_is_used_and_left_alone() {
    // It fills most of the card itself, which is no reason to refuse.
    let desk = Desk::new(Computer { answers: true, free: Some(100), ..Computer::default() });
    desk.paint().await.unwrap();
    assert!(desk.fake.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_leftover_container_is_replaced() {
    // Stopped when idle, or running without answering because the copy that started it is gone.
    for state in [State::Stopped, State::Running] {
        let desk = Desk::new(Computer { container: Some(state), ..off() });
        desk.paint().await.unwrap();
        assert_eq!(desk.fake.log(), ["remove", "start"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_strangers_container_is_never_touched() {
    let desk = Desk::new(Computer { container: Some(State::Foreign), ..off() });
    assert!(desk.refused().await.contains("didn't start"));
    assert!(desk.fake.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn missing_files_are_named_and_not_fetched() {
    let desk = Desk::new(Computer { missing: Some("model.gguf (4.3 GB)".into()), ..off() });
    assert!(desk.refused().await.contains("model.gguf (4.3 GB)"));
    assert!(desk.fake.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_full_card_is_named_before_and_after_the_start() {
    let desk = Desk::new(Computer { free: Some(900), ..off() });
    assert!(desk.refused().await.contains("900 MB"));
    assert!(desk.fake.log().is_empty());

    let desk = Desk::new(off());
    desk.paint().await.unwrap();
    desk.fake.0.lock().unwrap().free = Some(900);
    assert!(desk.refused().await.contains("900 MB"));
}

#[tokio::test(start_paused = true)]
async fn a_larger_picture_needs_more_memory() {
    let desk = Desk::new(Computer { free: Some(9000), ..off() });
    desk.paint().await.unwrap();
    let large = Wish { width: 2048, height: 2048, ..fox() };
    assert!(desk.painter().paint(&large).await.unwrap_err().to_string().contains("9000 MB"));
}

#[tokio::test(start_paused = true)]
async fn a_card_that_cannot_be_measured_is_tried() {
    let desk = Desk::new(Computer { free: None, ..off() });
    desk.paint().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_start_that_fails_says_why() {
    let desk = Desk::new(Computer { dies: true, loads_in: None, ..off() });
    assert!(desk.refused().await.contains("no CUDA device"));

    let desk = Desk::new(Computer { loads_in: None, ..off() });
    assert!(desk.refused().await.contains("didn't answer"));
    assert_eq!(desk.fake.log(), ["start", "remove"], "it would load forever");
}

#[tokio::test(start_paused = true)]
async fn a_held_gpu_lock_is_named_instead_of_hanging() {
    let desk = Desk::new(off());
    let path = desk.folder.path().join("heavy.lock");
    let other = File::create(&path).unwrap();
    other.lock().unwrap();
    let painter = desk.painter().sharing(path);
    let began = Instant::now();
    let why = painter.paint(&fox()).await.unwrap_err().to_string();
    assert!(why.contains("heavy.lock"), "{why}");
    assert!(began.elapsed() < Duration::from_secs(60));
    assert!(desk.fake.log().is_empty());
    other.unlock().unwrap();
    painter.paint(&fox()).await.unwrap();
}
