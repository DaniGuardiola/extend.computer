//! Pairing from the terminal, or from a script with one JSON object per line.
use crate::{
    ipc::{self, Reply, Request},
    paths,
    symbols::Symbol,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{BufRead, BufReader, Write},
    sync::mpsc,
};

enum Event {
    Service(Reply),
    ServiceClosed,
    Line(String),
    InputClosed,
}

/// The window stays open for as long as this process keeps its connection, so
/// an interrupted command closes it too.
pub fn pair(code: bool, json: bool) -> Result<()> {
    let result = run(&mut std::io::stdout().lock(), code, json);
    if let (true, Err(error)) = (json, &result) {
        println!(
            "{}",
            serde_json::to_string(&Reply::Error {
                message: format!("{error:#}")
            })?
        );
        std::process::exit(1);
    }
    result
}

fn run(output: &mut impl Write, code: bool, json: bool) -> Result<()> {
    let mut service = ipc::connect(&paths::socket())?
        .context("The receiver isn’t running. Start it with `extend-receiver install`.")?;
    ipc::send(&mut service, &Request::Pair { code })?;
    let (events, received) = mpsc::channel();
    let mut replies = BufReader::new(service.try_clone()?);
    let from_service = events.clone();
    std::thread::spawn(move || {
        while let Ok(Some(reply)) = ipc::receive(&mut replies) {
            let _ = from_service.send(Event::Service(reply));
        }
        let _ = from_service.send(Event::ServiceClosed);
    });
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = events.send(Event::Line(line));
        }
        let _ = events.send(Event::InputClosed);
    });
    // The number of the question on the screen, until it is answered.
    let mut asked = None;
    let (mut answered, mut input_open) = (false, true);
    loop {
        match received.recv()? {
            Event::Service(reply) => {
                match reply {
                    Reply::Symbols { question, .. } | Reply::Confirm { question, .. } => {
                        asked = Some(question);
                    }
                    Reply::Left => (asked, answered) = (None, false),
                    _ => {}
                }
                if matches!(reply, Reply::Symbols { .. } | Reply::Confirm { .. }) {
                    forget_unfinished_line();
                }
                if json {
                    writeln!(output, "{}", serde_json::to_string(&reply)?)?;
                } else {
                    show(output, &reply, code)?;
                }
                output.flush()?;
                match reply {
                    Reply::Result { paired: true, .. } => return Ok(()),
                    Reply::Result { .. } => std::process::exit(1),
                    Reply::Error { .. } if json => std::process::exit(1),
                    Reply::Error { message } => bail!(message),
                    _ => {}
                }
            }
            // Text typed before the question is not an answer to it.
            Event::Line(line) => {
                if let Some(question) = asked.take() {
                    answered = true;
                    let yes = confirms(&line);
                    ipc::send(&mut service, &Request::Answer { question, yes })?;
                    if yes && !json {
                        writeln!(output, "Waiting for the other device to confirm…")?;
                    }
                }
            }
            Event::InputClosed => input_open = false,
            Event::ServiceClosed => bail!("The receiver stopped."),
        }
        ensure!(
            input_open || answered,
            "Pairing needs an answer, but the input was closed."
        );
    }
}

/// Drops what was typed at a terminal without Enter. It would otherwise become
/// the start of the answer to a question that wasn't there yet.
fn forget_unfinished_line() {
    // SAFETY: this only discards input that nobody has read. It fails, changing
    // nothing, when the input is not a terminal.
    unsafe { libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH) };
}

fn confirms(line: &str) -> bool {
    ["y", "yes"].contains(&line.trim().to_ascii_lowercase().as_str())
}

fn show(output: &mut impl Write, reply: &Reply, by_code: bool) -> std::io::Result<()> {
    match reply {
        Reply::Window { name, addresses } => {
            writeln!(
                output,
                "On the other device, open extend.computer and choose Pair device."
            )?;
            if by_code {
                writeln!(
                    output,
                    "Choose Pair manually and enter this computer’s address and code:\n"
                )?;
                for address in addresses {
                    writeln!(output, "  Address: {address}")?;
                }
            } else {
                writeln!(
                    output,
                    "Then choose “{name}”. If it isn’t listed, run `extend-receiver pair --code`."
                )?;
                writeln!(output, "\nWaiting for a device. Press Ctrl-C to stop.")?;
            }
            Ok(())
        }
        Reply::Code { code } => {
            writeln!(output, "  Code:    {code}  (works once, for two minutes)")
        }
        Reply::Symbols { symbols, known, .. } => {
            if let Some(name) = known {
                writeln!(
                    output,
                    "\n“{name}” is already paired and wants to pair again."
                )?;
            }
            writeln!(
                output,
                "\nCompare these with the symbols on the other device:\n"
            )?;
            for (index, Symbol { emoji, name }) in symbols.iter().enumerate() {
                writeln!(output, "  {}. {emoji}  {name}", index + 1)?;
            }
            write!(output, "\nDo these match? [y/N] ")
        }
        Reply::Confirm { .. } => write!(
            output,
            "\nA device entered the code. Pair only if you’re expecting it.\nPair with it? [y/N] "
        ),
        Reply::Left => writeln!(
            output,
            "\n\nThat device stopped waiting for your answer. Pairing is still open."
        ),
        Reply::Result { message, .. } => writeln!(output, "\n{message}"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbols::symbols;

    fn shown(reply: Reply, with_code: bool) -> String {
        let mut output = Vec::new();
        show(&mut output, &reply, with_code).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn only_yes_confirms() {
        for line in ["y", "Y", "yes", " YES \r"] {
            assert!(confirms(line), "{line:?}");
        }
        for line in ["", " ", "n", "no", "yep", "true", "1", "yy", "y y"] {
            assert!(!confirms(line), "{line:?}");
        }
    }

    #[test]
    fn symbols_are_numbered_and_named() {
        let text = shown(
            Reply::Symbols {
                question: 1,
                id: "a".into(),
                known: Some("Mac".into()),
                symbols: symbols(&[0, 1, 2, 3, 4, 5, 6, 63]),
            },
            false,
        );
        assert!(text.contains("“Mac” is already paired"));
        assert!(text.contains("  1. 🐶  Dog\n"));
        assert!(text.contains("  8. 📌  Pin\n"));
        assert!(text.ends_with("Do these match? [y/N] "));
    }

    #[test]
    fn addresses_are_shown_only_with_a_code() {
        let window = || Reply::Window {
            name: "Deck".into(),
            addresses: vec!["10.0.0.2:48177".into()],
        };
        assert!(shown(window(), true).contains("Address: 10.0.0.2:48177"));
        assert!(!shown(window(), false).contains("10.0.0.2"));
        assert!(shown(window(), false).contains("“Deck”"));
    }

    #[test]
    fn json_lines_have_stable_names() {
        let line = |reply| serde_json::to_string(&reply).unwrap();
        assert_eq!(
            line(Reply::Confirm {
                question: 1,
                id: "a".into()
            }),
            r#"{"type":"confirm","question":1,"id":"a"}"#
        );
        assert_eq!(
            line(Reply::Symbols {
                question: 1,
                id: "a".into(),
                known: None,
                symbols: symbols(&[0; 8])[..1].into(),
            }),
            r#"{"type":"symbols","question":1,"id":"a","symbols":[{"emoji":"🐶","name":"Dog"}]}"#
        );
        assert_eq!(line(Reply::Left), r#"{"type":"left"}"#);
        assert_eq!(
            line(Reply::Result {
                paired: false,
                id: None,
                name: None,
                message: "No.".into(),
            }),
            r#"{"type":"result","paired":false,"message":"No."}"#
        );
    }
}
