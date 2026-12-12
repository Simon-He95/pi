use crate::{child_command, picker, run, status_code, Result};
use crossterm::{
    execute,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
use serde_json::Value;
use std::{
    env,
    io::{self, IsTerminal, Read, Seek, Write},
    path::Path,
    process::Stdio,
    sync::mpsc,
    thread,
    time::Duration,
};

struct Spinner;

impl Drop for Spinner {
    fn drop(&mut self) {
        let _ = execute!(
            io::stderr(),
            ResetColor,
            Print("\r"),
            Clear(ClearType::CurrentLine)
        );
    }
}

#[derive(Default)]
pub struct Diagnostics {
    pub missing_package: bool,
    pub workspace_package: Option<String>,
    pub unsupported_node: bool,
}

impl Diagnostics {
    fn inspect(&mut self, line: &str) {
        self.missing_package |= line.contains("Not Found - 404")
            || line.contains("404 Not Found")
            || line.contains("ERR_PNPM_FETCH_404");
        self.unsupported_node |=
            line.contains("pnpm versions with respective Node.js version support");
        if !line.contains("ERR_PNPM_NO_MATCHING_VERSION_INSIDE_WORKSPACE") {
            return;
        }
        if let Some((_, spec)) = line.split_once("No matching version found for") {
            let spec = spec.split_whitespace().next().unwrap_or("");
            let name = spec
                .get(1..)
                .and_then(|rest| rest.find('@'))
                .map_or(spec, |index| &spec[..index + 1]);
            let valid_part = |part: &str| {
                part.as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && part
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || b"._-".contains(&ch))
            };
            let valid = if let Some(scoped) = name.strip_prefix('@') {
                scoped
                    .split_once('/')
                    .is_some_and(|(scope, package)| valid_part(scope) && valid_part(package))
            } else {
                valid_part(name)
            };
            if valid {
                self.workspace_package = Some(name.to_owned());
            }
        }
    }
}

fn forward(mut input: impl Read, mut output: impl Write) -> io::Result<Diagnostics> {
    let mut diagnostics = Diagnostics::default();
    let mut line = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let len = input.read(&mut buffer)?;
        if len == 0 {
            diagnostics.inspect(&String::from_utf8_lossy(&line));
            return Ok(diagnostics);
        }
        output.write_all(&buffer[..len])?;
        output.flush()?;
        for chunk in buffer[..len].split_inclusive(|&byte| byte == b'\n') {
            line.extend_from_slice(chunk);
            if chunk.ends_with(b"\n") {
                diagnostics.inspect(&String::from_utf8_lossy(&line));
                line.clear();
            }
        }
    }
}

pub fn run_dependency(
    tool: &str,
    args: &[String],
    cwd: &Path,
    inspect: bool,
) -> Result<(i32, Diagnostics)> {
    let animate = io::stderr().is_terminal()
        && env::var("PI_SILENT").as_deref() != Ok("true")
        && env::var("TERM").as_deref() != Ok("dumb")
        && !env::var_os("CI").is_some_and(|value| !value.is_empty())
        && !(tool == "npm" && args[0] == "install" && env::var_os("PI_DEFAULT").is_none());
    if !animate && !inspect {
        return Ok((run(tool, args, cwd)?, Diagnostics::default()));
    }

    let mut child = child_command(tool, args, cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    thread::scope(|scope| -> Result<_> {
        let (completed, done) = mpsc::channel();
        scope.spawn(move || {
            let status = child.wait();
            let _ = completed.send(status);
        });
        let out = scope.spawn(move || -> io::Result<_> {
            if animate {
                let mut buffer = tempfile::tempfile()?;
                let diagnostics = forward(stdout, &mut buffer)?;
                buffer.rewind()?;
                Ok((diagnostics, Some(buffer)))
            } else {
                Ok((forward(stdout, io::stdout())?, None))
            }
        });
        let err = scope.spawn(move || forward(stderr, io::stderr()));
        let status = if animate {
            spin(args, done)?
        } else {
            done.recv()??
        };
        let (mut output, buffer) = out.join().unwrap()?;
        if let Some(mut buffer) = buffer {
            io::copy(&mut buffer, &mut io::stdout().lock())?;
        }
        let error = err.join().unwrap()?;
        output.missing_package |= error.missing_package;
        output.unsupported_node |= error.unsupported_node;
        output.workspace_package = output.workspace_package.or(error.workspace_package);
        Ok((status_code(status), output))
    })
}

fn spin(
    args: &[String],
    done: mpsc::Receiver<io::Result<std::process::ExitStatus>>,
) -> Result<std::process::ExitStatus> {
    let name = env::var("PI_SPINNER").unwrap_or_else(|_| "star".into());
    let catalog: Value = serde_json::from_str(include_str!("vendor/cli-spinners.json"))?;
    let style = catalog.get(&name).unwrap_or(&catalog["star"]);
    let frames = style["frames"].as_array().unwrap();
    let interval = Duration::from_millis(style["interval"].as_u64().unwrap());
    let color = match env::var("PI_COLOR").as_deref() {
        Ok("black") => Color::Black,
        Ok("red") => Color::Red,
        Ok("green") => Color::Green,
        Ok("blue") => Color::Blue,
        Ok("magenta") => Color::Magenta,
        Ok("cyan") => Color::Cyan,
        Ok("white") => Color::White,
        Ok("gray" | "grey") => Color::DarkGrey,
        _ => Color::Yellow,
    };
    let no_color = env::var_os("NO_COLOR").is_some();
    let message = match (args[0].as_str(), picker::zh()) {
        ("remove" | "uninstall", true) => "正在卸载依赖",
        ("remove" | "uninstall", false) => "Removing dependencies",
        (_, true) => "正在安装依赖",
        _ => "Installing dependencies",
    };

    let _spinner = Spinner;
    for frame in frames.iter().cycle() {
        let frame = frame.as_str().unwrap();
        let mut stderr = io::stderr();
        if !no_color {
            let _ = execute!(stderr, SetForegroundColor(color));
        }
        let _ = execute!(
            stderr,
            Print("\r"),
            Clear(ClearType::CurrentLine),
            Print(frame),
            ResetColor,
            Print(" "),
            Print(message)
        );
        match done.recv_timeout(interval) {
            Ok(result) => return Ok(result?),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("Package manager wait failed").into())
            }
        }
    }
    unreachable!("the spinner catalog has no empty animations");
}
