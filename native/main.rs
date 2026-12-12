mod history;
mod picker;
mod project;
mod scripts;

use project::Flags;
use std::{
    env,
    path::Path,
    process::{self, Command, ExitStatus},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() {
    let mut argv = env::args().skip(1);
    let command = argv.next().unwrap_or_else(|| "pi".into());
    let args = argv.collect::<Vec<_>>();
    match install_signal_handlers().and_then(|()| dispatch(&command, args)) {
        Ok(code) => process::exit(code),
        Err(error) => {
            eprintln!("[pi] {error}");
            process::exit(1);
        }
    }
}

#[cfg(unix)]
fn install_signal_handlers() -> Result<()> {
    Ok(picker::install_signal_handlers()?)
}

#[cfg(windows)]
fn install_signal_handlers() -> Result<()> {
    use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_C_EVENT};

    unsafe extern "system" fn on_control_event(event: u32) -> i32 {
        // The package manager receives Ctrl+C separately. Keep waiting for it to exit.
        i32::from(event == CTRL_C_EVENT)
    }

    unsafe { SetConsoleCtrlHandler(Some(on_control_event), 1) };
    Ok(())
}

fn status_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1)
    }
}

fn spawn(executable: &str, args: &[String], cwd: &Path) -> Result<process::Child> {
    #[cfg(windows)]
    let program = find_program(executable).unwrap_or_else(|| executable.into());
    #[cfg(not(windows))]
    let program = executable;
    Ok(Command::new(program)
        .args(args)
        .current_dir(cwd)
        .spawn()
        .map_err(|err| format!("Could not run {executable}: {err}"))?)
}

fn find_program(executable: &str) -> Option<std::path::PathBuf> {
    let path = env::var_os("PATH")?;
    #[cfg(windows)]
    let found = env::split_paths(&path)
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|ext| dir.join(format!("{executable}.{ext}"))))
        .find(|path| path.is_file());
    #[cfg(unix)]
    let found = {
        use std::os::unix::fs::PermissionsExt;
        env::split_paths(&path)
            .map(|dir| dir.join(executable))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
            })
    };
    found
}

fn run(executable: &str, args: &[String], cwd: &Path) -> Result<i32> {
    Ok(status_code(spawn(executable, args, cwd)?.wait()?))
}

fn parse_flags(args: Vec<String>) -> Result<(Flags, Vec<String>)> {
    let mut flags = Flags::default();
    let inspect = args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--show-tool" | "--list-tools"));
    let mut rest = Vec::new();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => {
                rest.push(arg);
                rest.extend(args);
                break;
            }
            "--choose-tool" => {
                flags.choose = true;
                if args.peek().is_some_and(|tool| project::supported(tool)) {
                    flags.preferred = args.next();
                }
            }
            "--forget-tool" => flags.forget = true,
            "--show-tool" => flags.inspect = true,
            "--list-tools" => {
                flags.inspect = true;
                flags.list = true;
            }
            "--json" if inspect => flags.json = true,
            _ if arg.starts_with("--choose-tool=") => {
                let tool = arg.trim_start_matches("--choose-tool=");
                if !project::supported(tool) {
                    return Err(format!(
                        "Unsupported tool \"{tool}\". Valid values: pnpm, yarn, bun, npm"
                    )
                    .into());
                }
                flags.choose = true;
                flags.preferred = Some(tool.into());
            }
            _ => rest.push(arg),
        }
    }
    flags.forget_only = flags.forget && !flags.choose && !flags.inspect && rest.is_empty();
    Ok((flags, rest))
}

fn dispatch(command: &str, mut args: Vec<String>) -> Result<i32> {
    match args.first().map(String::as_str) {
        Some("--version" | "-v") => {
            let version =
                serde_json::from_str::<serde_json::Value>(include_str!("../package.json"))?;
            let label = if picker::zh() {
                "pi 版本"
            } else {
                "pi version"
            };
            println!("{label}: {}", version["version"].as_str().unwrap());
            return Ok(0);
        }
        Some("--help" | "-h") => {
            print!("{}", include_str!("help.txt"));
            return Ok(0);
        }
        Some("--init") if command == "prun" => {
            history::init(&args[1..])?;
            return Ok(0);
        }
        Some("--doctor") if matches!(command, "prun" | "pfind") => {
            history::doctor();
            return Ok(0);
        }
        _ => {}
    }
    let cwd = env::current_dir()?;
    let package_root = project::ancestor(&cwd, "package.json");
    if matches!(command, "prun" | "pfind") {
        history::auto_init();
    }
    let (flags, mut args) = if matches!(command, "pi" | "pil" | "pci") {
        parse_flags(args)?
    } else {
        (Flags::default(), std::mem::take(&mut args))
    };
    if (flags.choose || flags.forget || flags.inspect) && package_root.is_none() {
        println!("This option is only available for package-manager selection in Node projects.");
        return Ok(0);
    }
    if package_root.is_none() {
        if cwd.join("main.go").is_file() || project::ancestor(&cwd, "go.mod").is_some() {
            let prefix = match command {
                "pi" if args.is_empty() => vec!["mod", "tidy"],
                "pi" => vec!["get"],
                "pui" => vec!["clean"],
                "pbuild" => vec!["build"],
                "pinit" => vec!["mod", "init"],
                "prun" | "pfind" => {
                    if let Some(file) =
                        scripts::language_file(&cwd, args.first().map_or("", String::as_str), "go")
                    {
                        let mut child = vec!["run".into(), file.to_string_lossy().into_owned()];
                        child.extend(args.into_iter().skip(1));
                        return run("go", &child, &cwd);
                    }
                    return scripts::run_scripts(command, &cwd, None, args);
                }
                _ => return Err("The command is not supported in Go projects".into()),
            };
            let child = prefix
                .into_iter()
                .map(str::to_owned)
                .chain(args)
                .collect::<Vec<_>>();
            return run("go", &child, &cwd);
        }
        let mut cargo_dir = cwd.clone();
        let cargo = project::ancestor(&cwd, "Cargo.toml").is_some()
            || args.first().is_some_and(|path| {
                let path = cwd.join(path);
                if path.join("Cargo.toml").is_file() {
                    cargo_dir = path;
                    true
                } else {
                    false
                }
            });
        if cargo {
            if cargo_dir != cwd {
                args.remove(0);
            }
            let action = match command {
                "pi" => "install",
                "pui" => "uninstall",
                "pbuild" => "build",
                "pinit" => "init",
                "prun" | "pfind" => "run",
                _ => return Err("The command is not supported in Rust projects".into()),
            };
            args.insert(0, action.into());
            return run("cargo", &args, &cargo_dir);
        }
    }

    match command {
        "prun" | "pfind" => scripts::run_scripts(command, &cwd, package_root.as_deref(), args),
        "pa" | "pu" => {
            let delegate = if command == "pa" { "na" } else { "nu" };
            eprintln!("[pi] `{command}` is deprecated. Use `{delegate}` directly.");
            run(delegate, &args, &cwd)
        }
        "pinit" => run(
            match project::detected(&cwd).as_str() {
                tool @ ("yarn" | "pnpm") => tool,
                _ => "npm",
            },
            &["init".into(), "-y".into()],
            &cwd,
        ),
        "pix" => run(
            if project::detected(&cwd) == "bun" {
                "bunx"
            } else {
                "npx"
            },
            &args,
            &cwd,
        ),
        "pbuild" => {
            println!("pbuild is only supported for Go/Rust projects (go build / cargo build).");
            Ok(0)
        }
        "pi" | "pci" | "pio" | "pil" | "pui" => {
            let Some(tool) = project::resolve(&cwd, &flags)? else {
                return Ok(0);
            };
            if flags.inspect || ((flags.choose || flags.forget) && args.is_empty()) {
                return Ok(0);
            }
            dependencies(command, &tool, &cwd, package_root.as_deref(), args)
        }
        _ => Err(format!("Unknown command {command}; run pi -h for help").into()),
    }
}

fn dependencies(
    command: &str,
    tool: &str,
    cwd: &Path,
    root: Option<&Path>,
    mut args: Vec<String>,
) -> Result<i32> {
    let mut chosen = Vec::new();
    if matches!(command, "pil" | "pui") && args.is_empty() {
        if !picker::interactive() {
            return Err(
                "No interactive TTY detected, please pass the dependency names directly.".into(),
            );
        }
        let package = root
            .and_then(|dir| project::read_json(&dir.join("package.json")))
            .unwrap_or_default();
        let dependencies: Vec<_> = ["dependencies", "devDependencies"]
            .into_iter()
            .filter_map(|kind| {
                package[kind].as_object().map(|deps| {
                    deps.iter()
                        .map(move |(name, version)| (name, version, kind == "devDependencies"))
                })
            })
            .flatten()
            .collect();
        let labels: Vec<_> = dependencies
            .iter()
            .map(|(name, version, _)| format!("{name}: {}", version.as_str().unwrap_or_default()))
            .collect();
        let prompt = match (command, picker::zh()) {
            ("pil", true) => "请选择要升级的依赖",
            ("pil", false) => "Select dependencies to upgrade",
            (_, true) => "请选择要卸载的依赖",
            _ => "Select a dependency to remove",
        };
        for index in picker::select(prompt, &labels, command == "pil")? {
            let (name, _, dev) = dependencies[index];
            args.push(name.clone());
            chosen.push(dev);
        }
        if args.is_empty() {
            return Ok(0);
        }
    }
    if command == "pui" {
        args.insert(0, if tool == "npm" { "uninstall" } else { "remove" }.into());
        return run(tool, &args, cwd);
    }
    let action = if tool == "npm" || !args.iter().any(|arg| !arg.starts_with('-')) {
        "install"
    } else {
        "add"
    };
    if command == "pil" {
        let mut shortcut = std::iter::once("pil".into())
            .chain(
                args.iter()
                    .filter(|arg| !matches!(arg.as_str(), "-S" | "-s"))
                    .map(|arg| arg.strip_suffix("@latest").unwrap_or(arg).to_owned()),
            )
            .collect::<Vec<_>>();
        for (index, dev) in chosen.iter().enumerate().rev() {
            if *dev {
                shortcut.insert(index + 2, "-D".into());
            }
        }
        let packages = args
            .iter()
            .filter(|arg| !arg.starts_with('-'))
            .collect::<Vec<_>>();
        let workspace = args.iter().find(|arg| matches!(arg.as_str(), "-w" | "-W"));
        let flags = args
            .iter()
            .filter(|arg| matches!(arg.as_str(), "-D" | "-d" | "-S" | "-s" | "-Dw" | "-DW"))
            .collect::<Vec<_>>();
        let mut groups: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        for (index, package) in packages.iter().enumerate() {
            let flag = flags.get(index).map(|flag| flag.as_str());
            let dev = chosen.get(index) == Some(&true)
                || matches!(flag, Some("-D" | "-d" | "-Dw" | "-DW"));
            let mut options = Vec::new();
            if matches!(flag, Some("-Dw" | "-DW")) {
                options.push(flag.unwrap().into());
            } else if dev {
                options.push(
                    workspace.map_or_else(|| "-D".into(), |flag| format!("-D{}", &flag[1..])),
                );
            } else if let Some(workspace) = workspace {
                options.push((*workspace).clone());
            }
            let latest = if package.ends_with("@latest") {
                (*package).clone()
            } else {
                format!("{package}@latest")
            };
            if let Some((_, packages)) = groups.iter_mut().find(|(flags, _)| *flags == options) {
                packages.push(latest);
            } else {
                groups.push((options, vec![latest]));
            }
        }
        history::record(&shortcut, true);
        let mut children = Vec::new();
        for (options, packages) in groups {
            let mut args = packages;
            args.extend(options);
            project::install_flags(tool, cwd, &mut args);
            args.insert(0, action.into());
            children.push(spawn(tool, &args, cwd));
        }
        let results: Vec<_> = children
            .into_iter()
            .map(|child| child.and_then(|mut child| Ok(status_code(child.wait()?))))
            .collect();
        let codes = results.into_iter().collect::<Result<Vec<_>>>()?;
        return Ok(codes.into_iter().find(|&code| code != 0).unwrap_or(0));
    }
    project::install_flags(tool, cwd, &mut args);
    if command == "pio" {
        args.push("--prefer-offline".into());
    } else if args.is_empty() && tool == "npm" {
        let sockets = env::var("PI_MaxSockets").unwrap_or_else(|_| "4".into());
        args.push(format!("--max-sockets={sockets}"));
    }
    args.insert(0, action.into());
    let status = run(tool, &args, cwd)?;
    if status == 0 && command != "pio" {
        args.insert(0, tool.into());
        history::record(&args, true);
    }
    Ok(status)
}
