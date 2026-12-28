//! Records a small window of its own for some seconds, with a very quiet beep. Run by hand:
//! cargo test -p blinkcap-recorder --test real -- --ignored

#[path = "../examples/stage/mod.rs"]
#[allow(dead_code)]
mod stage;

use std::sync::mpsc;
use std::thread::sleep;
use std::time::Duration;

use blinkcap_recorder::{Event, Options, Quality, Recording, Target};
use stage::Stage;

/// Rows of the first table with this name, which belongs to the picture track.
fn table(film: &[u8], name: &[u8; 4]) -> Vec<u32> {
    let Some(at) = film.windows(4).rposition(|part| part == b"moov") else {
        return Vec::new();
    };
    let Some(start) = film[at..]
        .windows(4)
        .position(|part| part == name)
        .map(|start| at + start)
    else {
        return Vec::new();
    };
    let size = u32::from_be_bytes(film[start - 4..start].try_into().unwrap_or_default()) as usize;
    film[start + 12..start - 4 + size]
        .as_chunks()
        .0
        .iter()
        .map(|row| u32::from_be_bytes(*row))
        .collect()
}

#[test]
#[ignore = "opens a small window and records it"]
fn every_picture_is_there_and_equally_long() -> Result<(), Box<dyn std::error::Error>> {
    let stage = Stage::open((40, 40), (600, 400), true, false)?;
    let folder = std::env::temp_dir().join(format!("blinkcap-real-{}", std::process::id()));
    for (fps, sound) in [(60, false), (60, true), (30, false), (30, true)] {
        let (tell, events) = mpsc::channel();
        let options = Options {
            target: Target::Window {
                handle: stage.window(),
            },
            fps,
            quality: Quality::High,
            pointer: false,
            system_sound: sound,
            microphone: false,
            microphone_id: None,
            file: folder.join("film.mp4"),
            work_dir: folder.join("work"),
        };
        let recording = Recording::start(options, move |event| drop(tell.send(event)))?;
        let limit = Duration::from_secs(20);
        assert!(matches!(events.recv_timeout(limit)?, Event::Started));
        sleep(Duration::from_millis(1500));
        recording.pause();
        sleep(Duration::from_millis(400));
        recording.resume();
        sleep(Duration::from_millis(2300));
        recording.stop();
        let Event::Stopped {
            file, length, note, ..
        } = events.recv_timeout(limit)?
        else {
            return Err("the recording did not end well".into());
        };
        let film = std::fs::read(&file)?;
        let pictures = (length.as_secs_f64() * fps as f64).round() as u32;
        assert_eq!(note, None);
        assert!((3.7..3.9).contains(&length.as_secs_f64()), "{length:?}");
        assert_eq!(
            table(&film, b"stts"),
            [pictures, 1000],
            "{fps} fps, sound {sound}"
        );
    }
    std::fs::remove_dir_all(&folder)?;
    Ok(())
}
