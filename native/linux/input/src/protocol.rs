//! The `inject-control` line protocol: docs/architecture/native-helpers.md.
use crate::{
    inject::{Injector, Output},
    pointer::Screens,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use extend_computer_agent::input::InputEvent;
use std::{
    io::{BufRead, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const HEARTBEAT: Duration = Duration::from_secs(2);
/// Lines come at least every half second. Without them a key's release may be
/// what is late, and the desktop would go on repeating the key.
const STALL: Duration = Duration::from_millis(800);

/// Reads lines on a thread of their own, so silence can be noticed.
pub fn lines(input: impl BufRead + Send + 'static) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in input.lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    receive
}

pub fn reply(out: &mut impl Write, text: &str) -> Result<()> {
    writeln!(out, "{text}")?;
    out.flush()?;
    Ok(())
}

/// Applies lines until they end, go silent or are invalid, or `stop` is set.
/// Returns once everything held is released.
pub fn receive<O: Output, S: Screens>(
    injector: &mut Injector<O, S>,
    input: &mpsc::Receiver<String>,
    out: &mut impl Write,
    stop: &AtomicBool,
    dry_run: bool,
) -> Result<()> {
    let mut last = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        match input.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if let Err(error) = apply(injector, line.trim()) {
                    break Err(error);
                }
                last = Instant::now();
                reply(out, "OK")?;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last.elapsed() > STALL {
                    if let Err(error) = injector.stall() {
                        break Err(error);
                    }
                }
            }
        }
        if last.elapsed() > HEARTBEAT {
            break Err(anyhow!("Input heartbeat stopped"));
        }
    };
    let released = injector.release();
    if dry_run {
        reply(out, &format!("RELEASED {}", injector.summary()))?;
    }
    reply(out, "STOP")?;
    if let Err(error) = result {
        eprintln!("Input stopped: {error:#}");
    }
    released
}

fn apply<O: Output, S: Screens>(injector: &mut Injector<O, S>, line: &str) -> Result<()> {
    if line == "ALIVE" {
        return Ok(());
    }
    if line.starts_with('{') {
        let event: InputEvent = serde_json::from_str(line)?;
        return injector.event(&event);
    }
    let mut parts = line.split_whitespace();
    let (Some(x), Some(y), None) = (parts.next(), parts.next(), parts.next()) else {
        bail!("Invalid input line");
    };
    let (x, y): (f64, f64) = (
        x.parse().context("Invalid pointer position")?,
        y.parse().context("Invalid pointer position")?,
    );
    ensure!(x.is_finite() && y.is_finite(), "Invalid pointer position");
    injector.move_to(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        inject::{
            tests::{Fixed, Recorder},
            Device, ScrollUnit, EV_KEY,
        },
        pointer::Screen,
    };

    const A_DOWN: &str = r#"{"kind":"mac_key","code":0,"down":true,"repeat":false}"#;

    /// Runs a session over these lines; `open` keeps its input from ending.
    fn session(input: &str, open: bool, stop: bool) -> (String, Recorder) {
        let recorder = Recorder::default();
        let mut injector =
            Injector::new(recorder.clone(), Fixed(Screen::Desktop), ScrollUnit::Mixed);
        let (send, receiver) = mpsc::channel();
        for line in input.lines() {
            send.send(line.to_string()).unwrap();
        }
        let _open = open.then_some(send);
        let mut out = Vec::new();
        let stop = AtomicBool::new(stop);
        receive(&mut injector, &receiver, &mut out, &stop, true).unwrap();
        (String::from_utf8(out).unwrap(), recorder)
    }

    const RELEASED: &str = "RELEASED keys=0 buttons=0 modifiers=0\nSTOP\n";

    #[test]
    fn each_line_gets_one_ok_and_the_end_releases() {
        let input = format!("ALIVE\n0.5 1\n{A_DOWN}\n");
        let (out, recorder) = session(&input, false, false);
        assert_eq!(out, format!("OK\nOK\nOK\n{RELEASED}"));
        let sent = recorder.0.borrow();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2], (Device::Keyboard, vec![(EV_KEY, 30, 0)]));
    }

    #[test]
    fn an_invalid_line_stops_before_later_ones() {
        for invalid in [
            "",
            "0.5",
            "0.5 0.5 0.5",
            "nan 0",
            "1.5 0",
            "HELLO THERE",
            r#"{"kind":"text","value":"a"}"#,
        ] {
            let (out, recorder) = session(&format!("{A_DOWN}\n{invalid}\nALIVE\n"), true, false);
            assert_eq!(out, format!("OK\n{RELEASED}"), "{invalid}");
            assert_eq!(recorder.0.borrow().len(), 2);
        }
    }

    #[test]
    fn silence_stops_the_session() {
        let start = Instant::now();
        let (out, _) = session(A_DOWN, true, false);
        assert_eq!(out, format!("OK\n{RELEASED}"));
        assert!((HEARTBEAT..HEARTBEAT * 2).contains(&start.elapsed()));
    }

    #[test]
    fn a_stall_releases_keys_but_not_modifiers() {
        let recorder = Recorder::default();
        let mut injector =
            Injector::new(recorder.clone(), Fixed(Screen::Desktop), ScrollUnit::Mixed);
        let (send, receiver) = mpsc::channel();
        send.send(r#"{"kind":"modifiers","mask":1}"#.into())
            .unwrap();
        send.send(A_DOWN.into()).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(STALL + Duration::from_millis(400));
            send.send("0.5 0.5".to_string()).unwrap();
        });
        let mut out = Vec::new();
        receive(
            &mut injector,
            &receiver,
            &mut out,
            &AtomicBool::new(false),
            true,
        )
        .unwrap();
        let sent = recorder.0.borrow();
        assert_eq!(sent[2], (Device::Keyboard, vec![(EV_KEY, 30, 0)]));
        assert_eq!(sent[3].0, Device::Pointer);
        assert_eq!(sent[4], (Device::Keyboard, vec![(EV_KEY, 42, 0)]));
    }

    #[test]
    fn a_signal_stops_the_session() {
        assert_eq!(session(A_DOWN, true, true).0, RELEASED);
    }

    #[test]
    fn lines_end_with_the_input() {
        let input = lines(std::io::Cursor::new("one\ntwo"));
        assert_eq!(input.iter().collect::<Vec<_>>(), ["one", "two"]);
    }
}
