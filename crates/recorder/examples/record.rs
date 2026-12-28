//! Records from the command line, for trying things out.
//!
//!   record --stage --seconds 5 --sound --out film.mp4
//!   record --stage --out film.mp4 --do 2:pause,4:resume,6:stop

mod stage;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use blinkcap_recorder::{Event, Options, Quality, Recording, Rect, Target, microphones, recover};
use stage::Stage;
use windows::Win32::Foundation::{FILETIME, POINT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessHandleCount, GetProcessTimes,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE,
};

const HELP: &str = "record [what] [options]
what:     --screen (default, the main one)  --region left,top,right,bottom  --window handle
          --stage (own small test window)   --stage-region (the same, as a region)
options:  --out file.mp4  --work folder  --seconds 5  --times 1  --fps 30|60  --small  --no-pointer
          --sound  --microphone  --microphone-id id  --size width,height --at left,top --busy (stage)
          --do second:what,...  with pause resume sound no-sound microphone no-microphone levels
               still move quiet beep resize=w/h minimise restore close stop discard kill
other:    --microphones   --recover (from --work into the folder of --out)
          --only-stage (shows the test window for --seconds and prints its handle)
          --poster file (raw BGRA)";

fn numbers(text: &str, by: char) -> Result<Vec<i32>, Box<dyn Error>> {
    Ok(text
        .split(by)
        .map(|part| part.trim().parse())
        .collect::<Result<_, _>>()?)
}

/// Processor time of this program so far, in seconds of one core.
fn worked() -> f64 {
    let mut times = [FILETIME::default(); 4];
    let [made, ended, kernel, user] = &mut times;
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), made, ended, kernel, user) };
    times[2..]
        .iter()
        .map(|time| ((time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64) as f64 / 1e7)
        .sum()
}

fn resources() -> String {
    let (mut memory, mut handles) = (PROCESS_MEMORY_COUNTERS::default(), 0);
    unsafe {
        let _ = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut memory,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        );
        let _ = GetProcessHandleCount(GetCurrentProcess(), &mut handles);
    }
    format!(
        "{:.0} MB, {handles} handles",
        memory.WorkingSetSize as f64 / 1e6
    )
}

fn main() -> Result<(), Box<dyn Error>> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    let screen = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let folder = std::env::temp_dir().join("blinkcap-example");
    let mut options = Options {
        target: Target::Monitor {
            handle: screen.0 as isize,
        },
        fps: 60,
        quality: Quality::High,
        pointer: true,
        system_sound: false,
        microphone: false,
        microphone_id: None,
        file: folder.join("film.mp4"),
        work_dir: folder.join("work"),
    };
    let (mut seconds, mut size, mut times, mut steps) = (5.0, (640, 360), 1, Vec::new());
    let (mut at, mut busy) = ((40, 40), false);
    let (mut own_stage, mut as_region, mut only_stage, mut recovering, mut poster_file) =
        (false, false, false, false, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--screen" => {}
            "--region" => {
                let sides = numbers(&value()?, ',')?;
                let [left, top, right, bottom] = sides[..] else {
                    return Err(HELP.into());
                };
                options.target = Target::Region {
                    rect: Rect {
                        left,
                        top,
                        right,
                        bottom,
                    },
                };
            }
            "--window" => {
                options.target = Target::Window {
                    handle: value()?.parse()?,
                }
            }
            "--stage" => own_stage = true,
            "--stage-region" => (own_stage, as_region) = (true, true),
            "--only-stage" => (own_stage, only_stage) = (true, true),
            "--size" => {
                let sides = numbers(&value()?, ',')?;
                let [width, height] = sides[..] else {
                    return Err(HELP.into());
                };
                size = (width, height);
            }
            "--at" => {
                let sides = numbers(&value()?, ',')?;
                let [left, top] = sides[..] else {
                    return Err(HELP.into());
                };
                at = (left, top);
            }
            "--busy" => busy = true,
            "--out" => options.file = PathBuf::from(value()?),
            "--work" => options.work_dir = PathBuf::from(value()?),
            "--poster" => poster_file = Some(PathBuf::from(value()?)),
            "--seconds" => seconds = value()?.parse()?,
            "--times" => times = value()?.parse()?,
            "--fps" => options.fps = value()?.parse()?,
            "--small" => options.quality = Quality::Small,
            "--no-pointer" => options.pointer = false,
            "--sound" => options.system_sound = true,
            "--microphone" => options.microphone = true,
            "--microphone-id" => options.microphone_id = Some(value()?),
            "--microphones" => {
                for microphone in microphones() {
                    println!("{}  {}", microphone.id, microphone.name);
                }
                return Ok(());
            }
            "--recover" => recovering = true,
            "--do" => {
                for step in value()?.split(',') {
                    let (at, what) = step.split_once(':').ok_or(HELP)?;
                    steps.push((at.parse::<f64>()?, what.to_owned()));
                }
            }
            _ => return Err(HELP.into()),
        }
    }
    if recovering {
        for file in recover(&options.work_dir, options.file.parent().ok_or(HELP)?) {
            println!("recovered {}", file.display());
        }
        return Ok(());
    }

    let mut stage = if own_stage {
        Some(Stage::open(at, size, true, busy)?)
    } else {
        None
    };
    if let Some(stage) = &stage {
        options.target = if as_region {
            Target::Region {
                rect: Rect {
                    left: at.0,
                    top: at.1,
                    right: at.0 + size.0,
                    bottom: at.1 + size.1,
                },
            }
        } else {
            Target::Window {
                handle: stage.window(),
            }
        };
        if only_stage {
            println!("{}", stage.window());
            std::thread::sleep(Duration::from_secs_f64(seconds));
            return Ok(());
        }
    }

    println!("before: {}", resources());
    if !steps
        .iter()
        .any(|(_, what)| what == "stop" || what == "discard" || what == "close")
    {
        steps.push((seconds, "stop".into()));
    }
    for _ in 0..times {
        record(options.clone(), &mut stage, &steps, poster_file.as_deref())?;
        println!("now: {}", resources());
    }
    drop(stage);
    std::thread::sleep(Duration::from_millis(300));
    println!("after: {}", resources());
    Ok(())
}

/// One recording with its steps, until its last event.
fn record(
    options: Options,
    stage: &mut Option<Stage>,
    steps: &[(f64, String)],
    poster_file: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let (tell, events) = mpsc::channel();
    let asked = Instant::now();
    let recording = Recording::start(options, move |event| drop(tell.send(event)))?;
    println!(
        "start returned after {:.1} ms",
        asked.elapsed().as_secs_f64() * 1000.0
    );

    let mut begun: Option<(Instant, f64)> = None;
    let mut steps = steps.iter().peekable();
    loop {
        let wait = match (begun, steps.peek()) {
            (Some((begin, _)), Some((at, _))) => {
                (begin + Duration::from_secs_f64(*at)).saturating_duration_since(Instant::now())
            }
            _ => Duration::from_secs(60),
        };
        match events.recv_timeout(wait) {
            Ok(Event::Started) => {
                let first_flash = 1.0 - stage::seconds().fract();
                println!(
                    "started after {:.0} ms",
                    asked.elapsed().as_secs_f64() * 1000.0
                );
                if stage.is_some() {
                    println!("first flash and beep belong at {first_flash:.4} s");
                }
                begun = Some((Instant::now(), worked()));
            }
            Ok(Event::SoundLost { microphone, why }) => {
                println!("sound lost (microphone: {microphone}): {why}")
            }
            Ok(Event::Stopped {
                file,
                length,
                poster,
                note,
            }) => {
                println!(
                    "stopped: {} {:.3} s, note {note:?}",
                    file.display(),
                    length.as_secs_f64()
                );
                if let Some(poster) = poster {
                    println!(
                        "poster {}x{}, {} bytes",
                        poster.width,
                        poster.height,
                        poster.bgra.len()
                    );
                    if let Some(path) = poster_file {
                        std::fs::write(path, &poster.bgra)?;
                    }
                }
                break;
            }
            Ok(Event::Discarded) => {
                println!("discarded");
                break;
            }
            Ok(Event::Failed { why, saved }) => {
                println!("failed: {why}; saved {saved:?}");
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("the recorder ended without a word".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let (Some((begin, before)), Some((_, what))) = (begun, steps.next()) else {
                    continue;
                };
                let front = unsafe { GetForegroundWindow() }.0 as isize;
                if stage.as_ref().is_some_and(|stage| stage.window() == front) {
                    println!("the stage has taken the focus!");
                }
                let passed = begin.elapsed().as_secs_f64();
                println!(
                    "{passed:.2} s: {what}, film {:.3} s",
                    recording.elapsed().as_secs_f64()
                );
                match (what.as_str(), &mut *stage) {
                    ("pause", _) => recording.pause(),
                    ("resume", _) => recording.resume(),
                    ("sound", _) => recording.set_system_sound(true),
                    ("no-sound", _) => recording.set_system_sound(false),
                    ("microphone", _) => recording.set_microphone(true),
                    ("no-microphone", _) => recording.set_microphone(false),
                    ("levels", _) => println!("levels {:?}", recording.levels()),
                    ("stop", _) => {
                        println!(
                            "processor: {:.1} % of one core; {}",
                            (worked() - before) / passed * 100.0,
                            resources()
                        );
                        recording.stop();
                    }
                    ("discard", _) => recording.discard(),
                    ("kill", _) => std::process::abort(),
                    ("still", Some(stage)) => stage.still(true),
                    ("move", Some(stage)) => stage.still(false),
                    ("quiet", Some(stage)) => stage.quiet(true),
                    ("beep", Some(stage)) => stage.quiet(false),
                    ("minimise", Some(stage)) => stage.show(SW_SHOWMINNOACTIVE),
                    ("restore", Some(stage)) => stage.show(SW_SHOWNOACTIVATE),
                    ("close", Some(stage)) => stage.close(),
                    (resize, Some(stage)) if resize.starts_with("resize=") => {
                        let sides = numbers(&resize[7..], '/')?;
                        let [width, height] = sides[..] else {
                            return Err(HELP.into());
                        };
                        stage.resize(width, height);
                    }
                    _ => return Err(format!("cannot do {what}").into()),
                }
            }
        }
    }
    drop(recording);
    Ok(())
}
