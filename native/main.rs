mod history;
mod picker;
mod progress;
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

fn run(executable: &str, args: &[String], cwd: &Path) -> Result<i32> {
    let status = child_command(executable, args, cwd)
        .status()
        .map_err(|err| format!("Could not run {executable}: {err}"))?;
    Ok(status_code(status))
}

fn child_command(executable: &str, args: &[String], cwd: &Path) -> Command {
    #[cfg(windows)]
    let program = find_program(executable).unwrap_or_else(|| executable.into());
    #[cfg(not(windows))]
    let program = executable;
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    command
}

fn pnpm_needs_npm(status: i32, cwd: &Path, reported_incompatibility: bool) -> bool {
    const DIAGNOSTIC: &str = "pnpm versions with respective Node.js version support";
    if !(1..128).contains(&status) {
        return false;
    }
    let unsupported = reported_incompatibility
        || child_command("pnpm", &["--version".into()], cwd)
            .output()
            .is_ok_and(|version| {
                !version.status.success()
                    && [&version.stdout, &version.stderr]
                        .iter()
                        .any(|stream| String::from_utf8_lossy(stream).contains(DIAGNOSTIC))
            });
    if unsupported {
        eprintln!(
            "{}",
            if picker::zh() {
                "正在尝试使用 npm 再次执行..."
            } else {
                "Trying to use npm to run again..."
            }
        );
    }
    unsupported
}

fn install(tool: &str, args: &[String], cwd: &Path) -> Result<i32> {
    let (mut status, mut diagnostics) = progress::run_dependency(tool, args, cwd, true)?;
    if tool == "pnpm" && pnpm_needs_npm(status, cwd, diagnostics.unsupported_node) {
        let mut fallback = vec![String::from("install")];
        let mut positional = false;
        for arg in &args[1..] {
            positional |= arg == "--";
            match arg.as_str() {
                "-w" | "-W" if !positional => {}
                "-Dw" | "-DW" if !positional => fallback.push("-D".into()),
                _ => fallback.push(arg.clone()),
            }
        }
        (status, diagnostics) = progress::run_dependency("npm", &fallback, cwd, true)?;
    } else if tool == "pnpm" && (1..128).contains(&status) {
        if let Some(package) = diagnostics.workspace_package {
            let mut latest = vec![format!("{package}@latest")];
            project::install_flags(tool, cwd, &mut latest);
            latest.insert(0, "add".into());
            eprintln!(
                "{}",
                if picker::zh() {
                    format!("正在将 workspace 依赖 {package} 升级到最新版本…")
                } else {
                    format!("Updating workspace dependency {package} to the latest version…")
                }
            );
            return run(tool, &latest, cwd);
        }
    }
    if status != 0 && diagnostics.missing_package {
        eprintln!(
            "{}",
            if picker::zh() {
                "找不到包或版本，请检查包名和版本号。"
            } else {
                "Package or version not found. Check the package name and version."
            }
        );
    }
    Ok(status)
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
    let manifest_path = cwd.join("package.json");
    let package_root = manifest_path.is_file().then_some(cwd.as_path());
    if matches!(command, "prun" | "pfind") {
        history::auto_init();
    }
    let (flags, mut args) = if matches!(command, "pi" | "pil" | "pci") {
        parse_flags(args)?
    } else {
        (Flags::default(), std::mem::take(&mut args))
    };
    if (flags.choose || flags.forget || flags.inspect) && package_root.is_none() {
        println!(
            "{}",
            if picker::zh() {
                "当前命令仅在 Node 项目的包管理场景下可用。"
            } else {
                "This option is only available for package-manager selection in Node projects."
            }
        );
        return Ok(0);
    }
    if package_root.is_none() {
        let tool = cwd.ancestors().find_map(|dir| {
            if dir.join("go.mod").is_file() || (dir == cwd && dir.join("main.go").is_file()) {
                Some("go")
            } else if dir.join("Cargo.toml").is_file() {
                Some("cargo")
            } else {
                None
            }
        });
        if tool == Some("go") {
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
                        let explicitly_absolute =
                            args.first().is_some_and(|arg| Path::new(arg).is_absolute());
                        let file = if explicitly_absolute {
                            file.as_path()
                        } else {
                            file.strip_prefix(&cwd).unwrap_or(&file)
                        };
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
        let cargo = tool == Some("cargo")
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
            let subproject = (cargo_dir != cwd).then(|| args.remove(0));
            let action = match command {
                "pi" => "install",
                "pui" => "uninstall",
                "pbuild" => "build",
                "pinit" => "init",
                "prun" | "pfind" => "run",
                _ => return Err("The command is not supported in Rust projects".into()),
            };
            if let Some(path) = subproject.filter(|_| matches!(action, "build" | "run")) {
                let manifest = Path::new(&path).join("Cargo.toml");
                args.splice(
                    ..0,
                    [
                        action.into(),
                        "--manifest-path".into(),
                        manifest.to_string_lossy().into_owned(),
                    ],
                );
                return run("cargo", &args, &cwd);
            }
            args.insert(0, action.into());
            return run("cargo", &args, &cargo_dir);
        }
    }

    if command == "pinit" {
        println!("Initializing project...");
    }
    if matches!(
        command,
        "pi" | "pci" | "pio" | "pil" | "pui" | "pinit" | "pix"
    ) {
        if package_root.is_none() {
            return Err(format!("{} is not a file", manifest_path.display()).into());
        }
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&manifest_path)?)
            .map_err(|error| format!("Could not read {}: {error}", manifest_path.display()))?;
    }

    match command {
        "prun" | "pfind" => scripts::run_scripts(command, &cwd, package_root, args),
        "pa" | "pu" => {
            let delegate = if command == "pa" { "na" } else { "nu" };
            eprintln!("[pi] `{command}` is deprecated. Use `{delegate}` directly.");
            if find_program(delegate).is_none() {
                return Err(format!(
                    "`{command}` delegates to `{delegate}`, but `{delegate}` is not installed."
                )
                .into());
            }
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
            dependencies(command, &tool, &cwd, package_root, args)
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
        for index in picker::select(
            prompt,
            &labels,
            if command == "pil" {
                picker::Mode::Multiple
            } else {
                picker::Mode::Single
            },
        )? {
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
        return progress::run_dependency(tool, &args, cwd, false).map(|(status, _)| status);
    }
    let add = if command == "pio" {
        !args.is_empty()
    } else {
        args.iter().any(|arg| !arg.starts_with('-'))
    };
    let action = if tool != "npm" && add {
        "add"
    } else {
        "install"
    };
    if command == "pil" {
        let mut shortcut = std::iter::once("pil".into())
            .chain(
                args.iter()
                    .map(|arg| arg.strip_suffix("@latest").unwrap_or(arg).to_owned()),
            )
            .collect::<Vec<_>>();
        if let Some(last_dev) = chosen.iter().rposition(|&dev| dev) {
            for (index, &dev) in chosen[..=last_dev].iter().enumerate().rev() {
                shortcut.insert(index + 2, if dev { "-D" } else { "-S" }.into());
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
        let manifest = root
            .and_then(|dir| project::read_json(&dir.join("package.json")))
            .unwrap_or_default();
        let mut versions = Vec::new();
        for package in packages {
            let name = package.strip_suffix("@latest").unwrap_or(package);
            let args = [
                "view".into(),
                name.into(),
                "version".into(),
                "--json".into(),
            ];
            let result = child_command("npm", &args, cwd).output()?;
            if !result.status.success() {
                eprint!("{}", String::from_utf8_lossy(&result.stderr));
                return Ok(status_code(result.status));
            }
            let version: String = serde_json::from_slice(&result.stdout)
                .map_err(|err| format!("Could not read the npm version of {name}: {err}"))?;
            let current = manifest["dependencies"][name]
                .as_str()
                .or_else(|| manifest["devDependencies"][name].as_str())
                .unwrap_or("—");
            versions.push(format!("{name} {current} → {version}"));
        }
        let mut status = 0;
        for (options, packages) in groups {
            let mut args = packages;
            args.extend(options);
            project::install_flags(tool, cwd, &mut args);
            args.insert(0, action.into());
            let code = install(tool, &args, cwd)?;
            if status == 0 {
                status = code;
            }
        }
        if status == 0 && !versions.is_empty() {
            println!("{}", versions.join("\n"));
        }
        return Ok(status);
    }
    project::install_flags(tool, cwd, &mut args);
    if command == "pio" {
        args.push("--prefer-offline".into());
    } else if args.is_empty() && tool == "npm" {
        let sockets = env::var("PI_MaxSockets").unwrap_or_else(|_| "4".into());
        args.push(format!("--max-sockets={sockets}"));
    }
    args.insert(0, action.into());
    let status = if command == "pio" {
        run(tool, &args, cwd)?
    } else {
        install(tool, &args, cwd)?
    };
    if status == 0 && command != "pio" {
        args.insert(0, tool.into());
        history::record(&args, true);
    }
    Ok(status)
}
