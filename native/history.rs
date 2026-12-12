use crate::{picker, project, Result};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{IsTerminal, Write},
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
    let bin = args
        .get(1)
        .cloned()
        .or_else(|| env::var("PRUN_BIN").ok())
        .unwrap_or_else(|| "prun".into());
    let template = match shell.as_str() {
        "zsh" => include_str!("hooks/zsh.txt"),
        "bash" => include_str!("hooks/bash.txt"),
        "fish" => include_str!("hooks/fish.txt"),
        "powershell" | "pwsh" => include_str!("hooks/pwsh.txt"),
        _ => return Err(format!("Unsupported shell: {shell}").into()),
    };
    if matches!(shell.as_str(), "powershell" | "pwsh") {
        let words = shlex::split(&bin).ok_or("Invalid PRUN_BIN")?;
        let quoted = words
            .iter()
            .map(|word| format!("'{}'", word.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(", ");
        print!("{}", template.replace("'PI_BIN_PLACEHOLDER'", &quoted));
    } else {
        print!("{}", template.replace("PI_BIN_PLACEHOLDER", &quote(&bin)));
    }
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

pub fn record(command: &[String], install: bool) {
    if suppressed() {
        return;
    }
    let command = command
        .iter()
        .map(|arg| quote(arg))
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
    let shell = shell();
    let (file, entry) = match shell.as_str() {
        "zsh" => (
            project::home().join(".zsh_history"),
            format!(": {}:0;{command}", time.as_secs()),
        ),
        "fish" => (
            project::home().join(".local/share/fish/fish_history"),
            format!("- cmd: {command}\n  when: {}", time.as_secs()),
        ),
        "bash" => (
            env::var_os("HISTFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| project::home().join(".bash_history")),
            if env::var_os("HISTTIMEFORMAT").is_some() {
                format!("#{}\n{command}", time.as_secs())
            } else {
                command
            },
        ),
        _ => return,
    };
    if let Ok(mut file) = OpenOptions::new().append(true).open(file) {
        let _ = writeln!(file, "{entry}");
    }
}
