//! The script that runs inside the generator's container, tried here with stand-ins for the server.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::{
    fs::File,
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime},
};

fn watched(turn: &Path, idle: u32, server: &str) -> Child {
    Command::new("sh")
        .args(["-c", include_str!("../src/watchdog.sh"), "watchdog"])
        .arg(turn)
        .args([&idle.to_string(), "sh", "-c", server])
        .env("TICK", "0.05")
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

fn turn(folder: &Path, age: Duration) -> File {
    let file = File::create(folder.join("turn")).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
    file
}

const HOUR: Duration = Duration::from_secs(3600);
/// Several looks of the watchdog. Being slow can hide a mistake here, but never cause a failure.
const A_WHILE: Duration = Duration::from_millis(500);

fn end(child: &mut Child) -> Option<i32> {
    let limit = Instant::now() + Duration::from_secs(30);
    while Instant::now() < limit {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    None
}

#[test]
fn an_idle_server_is_stopped() {
    let folder = tempfile::tempdir().unwrap();
    turn(folder.path(), HOUR);
    let gone = folder.path().join("gone");
    let server = format!("trap 'touch {}; exit 0' TERM; while :; do sleep 0.05; done", gone.display());
    assert_eq!(end(&mut watched(&folder.path().join("turn"), 60, &server)), Some(0));
    assert!(gone.exists(), "the server wasn't asked to stop");
}

#[test]
fn a_server_in_use_goes_on_however_long_it_takes() {
    let folder = tempfile::tempdir().unwrap();
    let file = turn(folder.path(), HOUR);
    file.lock().unwrap();
    let mut child = watched(&folder.path().join("turn"), 60, "exec sleep 600");
    sleep(A_WHILE);
    assert!(child.try_wait().unwrap().is_none(), "stopped while a picture was being made");
    // The end of a turn counts as use too.
    file.set_modified(SystemTime::now()).unwrap();
    file.unlock().unwrap();
    sleep(A_WHILE);
    assert!(child.try_wait().unwrap().is_none(), "stopped right after a picture");
    file.set_modified(SystemTime::now() - HOUR).unwrap();
    assert_eq!(end(&mut child), Some(0));
}

#[test]
fn a_server_that_fails_ends_the_container_with_its_status() {
    let folder = tempfile::tempdir().unwrap();
    turn(folder.path(), Duration::ZERO);
    assert_eq!(end(&mut watched(&folder.path().join("turn"), 60, "exit 3")), Some(3));
}

#[test]
fn a_lost_turn_file_stops_the_server() {
    let folder = tempfile::tempdir().unwrap();
    let gone = folder.path().join("gone");
    let server = format!("trap 'touch {}; exit 0' TERM; while :; do sleep 0.05; done", gone.display());
    assert_eq!(end(&mut watched(&folder.path().join("turn"), 60, &server)), Some(0));
    assert!(gone.exists(), "the server was left behind");
}
