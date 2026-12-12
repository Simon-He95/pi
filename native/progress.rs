use crate::{child_command, picker, run, status_code, Result};
use crossterm::{
    execute,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
use serde_json::Value;
use std::{
    env,
    io::{self, IsTerminal, Seek},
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

pub fn run_dependency(tool: &str, args: &[String], cwd: &Path) -> Result<i32> {
    if !io::stderr().is_terminal()
        || env::var("PI_SILENT").as_deref() == Ok("true")
        || env::var("TERM").as_deref() == Ok("dumb")
        || env::var_os("CI").is_some_and(|value| !value.is_empty())
        || (tool == "npm" && args[0] == "install" && env::var_os("PI_DEFAULT").is_none())
    {
        return run(tool, args, cwd);
    }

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

    let mut output = tempfile::tempfile()?;
    let mut child = child_command(tool, args, cwd)
        .stdout(Stdio::from(output.try_clone()?))
        .spawn()?;
    let (completed, done) = mpsc::channel();
    let status = thread::scope(|scope| {
        scope.spawn(|| {
            let _ = completed.send(child.wait());
        });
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
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Package manager wait failed"))
                }
            }
        }
        unreachable!("the spinner catalog has no empty animations");
    })?;
    output.rewind()?;
    io::copy(&mut output, &mut io::stdout().lock())?;
    Ok(status_code(status))
}
