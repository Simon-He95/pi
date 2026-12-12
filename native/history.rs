use crate::{picker, project, Result};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn enabled(name: &str) -> bool {
    matches!(
        env::var(name)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

fn suppressed() -> bool {
    enabled("CCOMMAND_NO_HISTORY") || enabled("NO_HISTORY")
}

fn shell() -> String {
    if let Ok(shell) = env::var("PRUN_HISTORY_SHELL") {
        return shell;
    }
    for (variable, shell) in [
        ("FISH_VERSION", "fish"),
        ("ZSH_VERSION", "zsh"),
        ("BASH_VERSION", "bash"),
    ] {
        if env::var_os(variable).is_some() {
            return shell.into();
        }
    }
    if env::var_os("POWERSHELL_DISTRIBUTION_CHANNEL").is_some() {
        return "pwsh".into();
    }
    if let Some(name) = env::var_os("SHELL")
        .as_deref()
        .and_then(|arg| Path::new(arg).file_stem())
    {
        let name = name.to_string_lossy();
        return if name == "sh" {
            "bash".into()
        } else {
            name.into_owned()
        };
    }
    if cfg!(windows) { "powershell" } else { "zsh" }.into()
}

fn hint_path() -> PathBuf {
    env::var_os("CCOMMAND_HISTORY_HINT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| project::home().join(".cache"))
                .join("ccommand/last-history")
        })
}

fn profile(shell: &str) -> Option<(PathBuf, String)> {
    Some(match shell {
        "zsh" => (
            env::var_os("ZDOTDIR")
                .map(PathBuf::from)
                .unwrap_or_else(project::home)
                .join(".zshrc"),
            "eval \"$(prun --init zsh)\"".into(),
        ),
        "bash" => (
            project::home().join(".bashrc"),
            "eval \"$(prun --init bash)\"".into(),
        ),
        "fish" => (
            project::config_home().join("fish/config.fish"),
            "prun --init fish | source".into(),
        ),
        "powershell" | "pwsh" => {
            let root = if cfg!(windows) {
                env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_else(project::home)
                    .join(if shell == "pwsh" {
                        "Documents/PowerShell"
                    } else {
                        "Documents/WindowsPowerShell"
                    })
            } else {
                project::config_home().join("powershell")
            };
            (
                root.join("Microsoft.PowerShell_profile.ps1"),
                format!("prun --init {shell} | Out-String | Invoke-Expression"),
            )
        }
        _ => return None,
    })
}

fn has_hook(contents: &str) -> bool {
    contents.lines().any(|line| {
        line.split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|words| words[0].ends_with("prun") && words[1].starts_with("--init"))
    })
}

pub fn auto_init() {
    if !picker::interactive()
        || env::var_os("CI").is_some_and(|value| !value.is_empty())
        || enabled("PI_NO_AUTO_INIT")
        || enabled("PRUN_NO_AUTO_INIT")
        || !(enabled("PI_AUTO_INIT") || enabled("PRUN_AUTO_INIT"))
    {
        return;
    }
    let Some((path, line)) = profile(&shell()) else {
        return;
    };
    let contents = fs::read_to_string(&path).unwrap_or_default();
    if has_hook(&contents) {
        return;
    }
    let prefix = if contents.is_empty() || contents.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    if fs::create_dir_all(path.parent().unwrap()).is_ok()
        && OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .and_then(|mut file| writeln!(file, "{prefix}{line}"))
            .is_ok()
    {
        println!("Installed shell hook into {}.\nThis terminal is not updated yet. Run: {line}\nOr reopen the terminal.", path.display());
    }
}

pub fn init(args: &[String]) -> Result<()> {
    let shell = args.first().map_or_else(shell, |name| {
        name.to_ascii_lowercase().trim_end_matches(".exe").into()
    });
    let override_bin = args
        .get(1)
        .filter(|arg| !arg.is_empty())
        .cloned()
        .or_else(|| env::var("PRUN_BIN").ok().filter(|arg| !arg.is_empty()));
    let bin = override_bin.as_deref().unwrap_or("prun");
    let native = if override_bin.is_none() {
        env::current_exe()
            .ok()
            .and_then(|path| path.into_os_string().into_string().ok())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let template = match shell.as_str() {
        "zsh" => include_str!("hooks/zsh.txt"),
        "bash" => include_str!("hooks/bash.txt"),
        "fish" => include_str!("hooks/fish.txt"),
        "powershell" | "pwsh" => include_str!("hooks/pwsh.txt"),
        _ => return Err(format!("Unsupported shell: {shell}").into()),
    };
    let words = shlex::split(bin).ok_or("Invalid PRUN_BIN")?;
    let (placeholder, separator) = if matches!(shell.as_str(), "powershell" | "pwsh") {
        ("'PI_BIN_PLACEHOLDER'", ", ")
    } else {
        ("PI_BIN_PLACEHOLDER", " ")
    };
    let quoted = words
        .iter()
        .map(|word| quote_for_shell(word, &shell))
        .collect::<Vec<_>>()
        .join(separator);
    let hook = template
        .replace("PI_SHELL_PLACEHOLDER", &shell)
        .split("PI_NATIVE_PLACEHOLDER")
        .map(|part| part.replace(placeholder, &quoted))
        .collect::<Vec<_>>()
        .join(&quote_for_shell(&native, &shell));
    print!("{hook}");
    Ok(())
}

pub fn doctor() {
    let yes = |flag| if flag { "yes" } else { "no" };
    let shell = shell();
    let profile = profile(&shell).map(|(path, _)| path);
    let contents = profile
        .as_ref()
        .and_then(|path| fs::read_to_string(path).ok());
    let hint = hint_path();
    let hint_value = fs::read_to_string(&hint).ok();
    println!(
        "shell detected: {shell}\nhook active: {}",
        yes(env::var("PRUN_HOOK_ACTIVE").as_deref() == Ok("1"))
    );
    println!(
        "profile path: {}\nprofile exists: {}\nprofile contains prun --init: {}",
        profile
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or("(unsupported shell)"),
        yes(contents.is_some()),
        yes(contents.as_deref().is_some_and(has_hook))
    );
    println!(
        "history hint path: {}\nlast hint exists: {}\nlast hint value: {}",
        hint.display(),
        yes(hint_value.is_some()),
        hint_value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("(empty)")
    );
    println!(
        "stdin isTTY: {}\nstdout isTTY: {}",
        yes(std::io::stdin().is_terminal()),
        yes(std::io::stdout().is_terminal())
    );
    for variable in ["CCOMMAND_NO_HISTORY", "NO_HISTORY"] {
        println!("{variable}: {}", env::var(variable).unwrap_or_default());
    }
    if matches!(shell.as_str(), "powershell" | "pwsh") {
        for (label, variable, default) in [
            ("PSReadLine loaded", "PRUN_PSREADLINE_LOADED", "(unknown)"),
            ("HistorySavePath", "PRUN_PSREADLINE_HISTORY_SAVE_PATH", ""),
            ("HistorySaveStyle", "PRUN_PSREADLINE_HISTORY_SAVE_STYLE", ""),
        ] {
            println!(
                "{label}: {}",
                env::var(variable).unwrap_or_else(|_| default.into())
            );
        }
    }
}

pub fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_./:@%+=,-".contains(&c))
    {
        arg.into()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn quote_for_shell(arg: &str, shell: &str) -> String {
    match shell {
        "powershell" | "pwsh" => format!(
            "'{}'",
            arg.replace('\'', "''")
                .replace('‘', "‘‘")
                .replace('’', "’’")
                .replace('‚', "‚‚")
                .replace('‛', "‛‛")
        ),
        "fish" => format!("'{}'", arg.replace('\\', "\\\\").replace('\'', "\\'")),
        _ => quote(arg),
    }
}

pub fn record(command: &[String], install: bool) {
    if suppressed() {
        return;
    }
    let history_shell = env::var("PRUN_HISTORY_SHELL").unwrap_or_else(|_| {
        env::var_os("SHELL")
            .as_deref()
            .and_then(|value| Path::new(value).file_stem())
            .and_then(|value| value.to_str())
            .unwrap_or(if cfg!(windows) { "powershell" } else { "bash" })
            .into()
    });
    let shell = history_shell.as_str();
    if shell == "fish" && env::var_os("fish_history").is_some_and(|value| value.is_empty()) {
        return;
    }
    let command = command
        .iter()
        .map(|arg| {
            let simple = quote(arg);
            if simple == *arg && (!matches!(shell, "powershell" | "pwsh") || !arg.starts_with('@'))
            {
                simple
            } else {
                quote_for_shell(arg, shell)
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if command.contains(['\r', '\n']) {
        return;
    }
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let hint = hint_path();
    let parent = hint
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let _ = fs::create_dir_all(parent)
        .and_then(|_| fs::write(hint, format!("{}\t{command}\n", time.as_millis())));
    if !install && !enabled("CCOMMAND_DIRECT_HISTORY") {
        return;
    }
    let file = match shell {
        "zsh" => env::var_os("HISTFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| project::home().join(".zsh_history")),
        "fish" => {
            let session = env::var("fish_history").unwrap_or_else(|_| "fish".into());
            let session = if session == "default" {
                "fish"
            } else {
                &session
            };
            if !session
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return;
            }
            let dir = env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| project::home().join(".local/share"))
                .join("fish");
            if fs::create_dir_all(&dir).is_err() {
                return;
            }
            dir.join(format!("{session}_history"))
        }
        "powershell" | "pwsh" => return,
        _ => env::var_os("HISTFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| project::home().join(".bash_history")),
    };
    let format = if matches!(shell, "fish" | "zsh") {
        shell
    } else {
        "bash"
    };
    let _ = persist_history(&file, format, &command, time.as_secs());
}

fn persist_history(file: &Path, shell: &str, command: &str, seconds: u64) -> io::Result<()> {
    let contents = match fs::read_to_string(file) {
        Err(error) if shell == "fish" && error.kind() == io::ErrorKind::NotFound => String::new(),
        result => result?,
    };
    let fish_command = command.replace('\\', "\\\\");
    let command = if shell == "fish" {
        &fish_command
    } else {
        command
    };
    let mut lines = contents.lines().peekable();
    let mut entries = Vec::new();
    let mut matched_fish = None;
    while let Some(line) = lines.next() {
        let mut entry = line.to_owned();
        let text = match shell {
            "zsh" if line.starts_with(": ") => line.split_once(';').map_or(line, |(_, text)| text),
            "fish" if line.starts_with("- cmd: ") => {
                while lines
                    .peek()
                    .is_some_and(|line| line.is_empty() || line.starts_with(' '))
                {
                    entry.push('\n');
                    entry.push_str(lines.next().unwrap());
                }
                &line[7..]
            }
            "bash"
                if line
                    .strip_prefix('#')
                    .is_some_and(|time| time.parse::<u64>().is_ok())
                    && lines.peek().is_some() =>
            {
                let next = lines.next().unwrap();
                entry.push('\n');
                entry.push_str(next);
                next
            }
            _ => line,
        };
        if text.trim() != command {
            entries.push(entry);
        } else if shell == "fish" {
            matched_fish = Some(entry);
        }
    }
    let entry = match shell {
        "zsh" => format!(": {seconds}:0;{command}"),
        "fish" => {
            let mut entry = format!("- cmd: {command}\n  when: {seconds}");
            if let Some(previous) = matched_fish {
                for line in previous
                    .lines()
                    .skip(1)
                    .filter(|line| !line.trim_start().starts_with("when:"))
                {
                    entry.push('\n');
                    entry.push_str(line);
                }
            }
            entry
        }
        _ if env::var_os("HISTTIMEFORMAT").is_some() => format!("#{seconds}\n{command}"),
        _ => command.into(),
    };
    let parent = file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = fs::metadata(file) {
        output.as_file().set_permissions(metadata.permissions())?;
    }
    for entry in entries {
        writeln!(output, "{entry}")?;
    }
    writeln!(output, "{entry}")?;
    output.persist(file)?;
    Ok(())
}
