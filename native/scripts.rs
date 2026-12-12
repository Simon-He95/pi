use crate::{find_program, history, picker, pnpm_needs_npm, project, run, Result};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

struct Task {
    name: String,
    package: String,
    dir: PathBuf,
    body: String,
}

fn manifests(root: &Path, tool: &str) -> Vec<PathBuf> {
    let patterns = if tool == "pnpm" {
        fs::read_to_string(root.join("pnpm-workspace.yaml"))
            .ok()
            .and_then(|text| serde_yaml::from_str::<Value>(&text).ok())
            .and_then(|data| data["packages"].as_array().cloned())
    } else {
        project::read_json(&root.join("package.json")).and_then(|data| {
            let workspaces = &data["workspaces"];
            workspaces
                .as_array()
                .or_else(|| workspaces["packages"].as_array())
                .cloned()
        })
    };
    let mut files = vec![root.join("package.json")];
    if let Some(patterns) = patterns {
        let options = farmfe_ecosystem_glob::CompileOptions {
            dot: true,
            nonegate: true,
            ..Default::default()
        };
        let (mut includes, mut excludes) = (Vec::new(), Vec::new());
        let mut search_roots: BTreeMap<PathBuf, usize> = BTreeMap::new();
        let excluded = ["node_modules", ".git"];
        for pattern in patterns.iter().filter_map(Value::as_str) {
            let (pattern, exclude) = match pattern
                .strip_prefix('!')
                .filter(|rest| !rest.starts_with('('))
            {
                Some(pattern) => (pattern, true),
                None => (pattern, false),
            };
            let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
            let Ok(matcher) = farmfe_ecosystem_glob::compile_matcher(pattern, &options) else {
                continue;
            };
            if exclude {
                excludes.push(matcher);
                continue;
            }
            let mut base = root.to_path_buf();
            let mut reachable = true;
            let mut literal_segments = 0;
            // Stop before the first glob component. WalkDir would not follow symlinked directories.
            for segment in pattern.split('/') {
                if segment.is_empty()
                    || matches!(segment, "." | "..")
                    || !segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"@._- ".contains(&byte))
                {
                    break;
                }
                base.push(segment);
                literal_segments += 1;
                if excluded.contains(&segment)
                    || !fs::symlink_metadata(&base).is_ok_and(|metadata| metadata.is_dir())
                {
                    reachable = false;
                    break;
                }
            }
            if reachable {
                includes.push(matcher);
                let depth = if !pattern.contains("**")
                    && pattern
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"@._- /*?".contains(&byte))
                {
                    pattern.split('/').count() - literal_segments + 1
                } else {
                    usize::MAX
                };
                search_roots
                    .entry(base)
                    .and_modify(|previous| *previous = (*previous).max(depth))
                    .or_insert(depth);
            }
        }
        let mut covered: Option<(PathBuf, usize)> = None;
        for (base, depth) in search_roots {
            if covered.as_ref().is_some_and(|(parent, parent_depth)| {
                base.strip_prefix(parent).is_ok_and(|relative| {
                    relative.components().count().saturating_add(depth) <= *parent_depth
                })
            }) {
                continue;
            }
            files.extend(
                files_below(WalkDir::new(&base).max_depth(depth), &excluded).filter(|path| {
                    if !path.file_name().is_some_and(|name| name == "package.json") {
                        return false;
                    }
                    let relative = path.parent().unwrap().strip_prefix(root).unwrap();
                    let relative = relative
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/");
                    includes
                        .iter()
                        .any(|pattern| pattern.is_match(&relative).unwrap_or(false))
                        && !excludes
                            .iter()
                            .any(|pattern| pattern.is_match(&relative).unwrap_or(false))
                }),
            );
            covered = Some((base, depth));
        }
    }
    files.sort();
    files.dedup();
    files
}

fn files_below<'a>(
    walker: WalkDir,
    excluded_dirs: &'a [&'a str],
) -> impl Iterator<Item = PathBuf> + 'a {
    walker
        .sort_by_file_name()
        .into_iter()
        .filter_entry(move |entry| {
            entry.depth() == 0
                || !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| excluded_dirs.contains(&name))
        })
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
}

fn load_tasks(manifests: Vec<PathBuf>) -> Vec<Task> {
    let mut tasks = Vec::new();
    for manifest in manifests {
        let Some(package) = project::read_json(&manifest) else {
            continue;
        };
        let dir = manifest.parent().unwrap();
        let Some(scripts) = package["scripts"].as_object() else {
            continue;
        };
        let name = package["name"]
            .as_str()
            .or_else(|| dir.file_name().and_then(|name| name.to_str()))
            .unwrap_or_default();
        tasks.extend(
            scripts
                .iter()
                .filter(|(script, _)| !script.starts_with("//"))
                .map(|(script, body)| Task {
                    name: script.clone(),
                    package: name.into(),
                    dir: dir.into(),
                    body: body.as_str().unwrap_or_default().into(),
                }),
        );
    }
    tasks
}

pub fn language_file(root: &Path, name: &str, extension: &str) -> Option<PathBuf> {
    if name.is_empty() {
        let path = root.join(format!("main.{extension}"));
        return path.is_file().then_some(path);
    }
    let direct = root.join(name);
    if direct.is_file() && direct.extension().is_some_and(|suffix| suffix == extension) {
        return Some(direct);
    }
    let file = format!("{name}.{extension}");
    let main = Path::new(name).join(format!("main.{extension}"));
    files_below(
        WalkDir::new(root),
        &["node_modules", ".git", "target", ".venv", "__pycache__"],
    )
    .find(|path| {
        path.ends_with(&file)
            || path.ends_with(&main)
            || (path.ends_with(name) && path.extension().is_some_and(|suffix| suffix == extension))
    })
}

pub fn run_scripts(
    command: &str,
    cwd: &Path,
    package_root: Option<&Path>,
    mut args: Vec<String>,
) -> Result<i32> {
    let find = command == "pfind";
    let allow_picker = picker::interactive()
        && !std::env::var_os("CI").is_some_and(|value| !value.is_empty())
        && ![
            "CCOMMAND_NO_PICKER",
            "NO_PICKER",
            "CCOMMAND_NO_GUM",
            "NO_GUM",
        ]
        .iter()
        .any(|name| history::enabled(name));
    let root = package_root.unwrap_or(cwd);
    let workspace = cwd
        .ancestors()
        .find(|dir| {
            dir.join("pnpm-workspace.yaml").is_file()
                || project::read_json(&dir.join("package.json"))
                    .is_some_and(|data| !data["workspaces"].is_null())
        })
        .unwrap_or(root);
    let detected = project::detected(if find { workspace } else { cwd });
    let tool = detected.as_str();
    let mut tasks = load_tasks(if find && root.join("package.json").is_file() {
        manifests(workspace, tool)
    } else {
        vec![root.join("package.json")]
    });
    let makefile = root.join("Makefile");
    let make = !find && package_root.is_none() && makefile.is_file();
    if make {
        let source = fs::read_to_string(makefile)?;
        let mut declaration = false;
        for line in source.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let targets = match line.strip_prefix(".PHONY:") {
                Some(targets) => targets,
                None if declaration => line,
                None => continue,
            };
            declaration = targets.ends_with('\\');
            for name in targets.trim_end_matches('\\').split_whitespace() {
                if tasks.iter().any(|task| task.name == name) {
                    continue;
                }
                let mut lines = source.lines();
                let body = lines
                    .find_map(|line| {
                        let (target, dependencies) = line.split_once(':')?;
                        (target.trim() == name).then_some(dependencies.trim())
                    })
                    .map(|dependencies| {
                        if let Some((_, recipe)) = dependencies.split_once(';') {
                            recipe.trim()
                        } else if let Some(recipe) =
                            lines.next().filter(|line| line.starts_with('\t'))
                        {
                            recipe.trim()
                        } else {
                            dependencies
                        }
                    })
                    .unwrap_or_default();
                tasks.push(Task {
                    name: name.into(),
                    package: String::new(),
                    dir: root.into(),
                    body: body.into(),
                });
            }
        }
    }
    let tool = if make { "make" } else { tool };
    let prompt = if picker::zh() {
        "请选择要执行的脚本"
    } else {
        "Select a script"
    };
    let mut package_argument = false;
    if let Some(package) = args.first().filter(|_| find).and_then(|name| {
        tasks
            .iter()
            .find(|task| {
                task.package == *name
                    || task
                        .dir
                        .strip_prefix(workspace)
                        .is_ok_and(|dir| dir == Path::new(name))
            })
            .or_else(|| {
                if !name.starts_with('-')
                    && (args.get(1).is_some_and(|arg| !arg.starts_with('-'))
                        || !tasks.iter().any(|task| task.name == *name))
                {
                    tasks.iter().find(|task| {
                        task.package.contains(name)
                            || task
                                .dir
                                .strip_prefix(workspace)
                                .is_ok_and(|dir| dir.to_string_lossy().contains(name))
                    })
                } else {
                    None
                }
            })
            .map(|task| task.dir.clone())
    }) {
        args.remove(0);
        tasks.retain(|task| task.dir == package);
        package_argument = true;
    }
    if find
        && !package_argument
        && allow_picker
        && matches!(tool, "pnpm" | "yarn")
        && args.first().is_none_or(|arg| arg.starts_with('-'))
    {
        let mut packages: Vec<(&PathBuf, String)> = Vec::new();
        for task in &tasks {
            if task.dir != workspace && !packages.last().is_some_and(|(dir, _)| **dir == task.dir) {
                packages.push((
                    &task.dir,
                    format!(
                        "{}  -  {}",
                        task.package,
                        task.dir
                            .strip_prefix(workspace)
                            .unwrap_or(&task.dir)
                            .display()
                    ),
                ));
            }
        }
        if !packages.is_empty() {
            let labels = packages
                .iter()
                .map(|(_, label)| label.clone())
                .collect::<Vec<_>>();
            let prompt = if picker::zh() {
                "请选择要执行的目录"
            } else {
                "Select a workspace package"
            };
            let selected = picker::select(prompt, &labels, picker::Mode::Script)?;
            let Some(&index) = selected.first() else {
                return Ok(130);
            };
            let dir = packages[index].0.clone();
            tasks.retain(|task| task.dir == dir);
            package_argument = true;
        }
    }
    let request = if args.first().is_some_and(|arg| !arg.starts_with('-')) {
        args.remove(0)
    } else {
        String::new()
    };
    if matches!(
        Path::new(&request).extension().and_then(|ext| ext.to_str()),
        Some("py" | "rs")
    ) && cwd.join(&request).is_file()
    {
        return Ok(run_file(command, cwd, &request, &args)?.unwrap());
    }
    let choices = if find || request.is_empty() {
        let exact = tasks
            .iter()
            .filter(|task| task.name == request)
            .collect::<Vec<_>>();
        if exact.is_empty() {
            let query = request.to_lowercase();
            tasks
                .iter()
                .filter(|task| picker::score(&task.name.to_lowercase(), &query).is_some())
                .collect()
        } else {
            exact
        }
    } else {
        tasks
            .iter()
            .find(|task| task.name == request)
            .or_else(|| tasks.iter().find(|task| task.name.starts_with(&request)))
            .or_else(|| {
                tasks
                    .iter()
                    .find(|task| legacy_script_match(&task.name, &request))
            })
            .into_iter()
            .collect()
    };
    let task = match choices.as_slice() {
        [task] if !request.is_empty() => *task,
        [] => {
            if let Some(status) = run_file(command, cwd, &request, &args)? {
                return Ok(status);
            }
            if !find && package_root.is_none() && tasks.is_empty() {
                println!(
                    "{}",
                    if picker::zh() {
                        "当前目录并未找到 package.json 文件"
                    } else {
                        "package.json file not found in current directory"
                    }
                );
                return Ok(0);
            }
            return Err(if request.is_empty() {
                "No scripts found".into()
            } else {
                format!("No script matches {request}").into()
            });
        }
        _ => {
            if !allow_picker {
                return Err(
                    "No interactive TTY detected, please pass a package or script name directly."
                        .into(),
                );
            }
            let same_package = choices.iter().all(|task| task.dir == choices[0].dir);
            let heading = if same_package && !choices[0].package.is_empty() {
                format!("{} · {prompt}", choices[0].package)
            } else {
                prompt.to_owned()
            };
            let names: Vec<_> = choices
                .iter()
                .map(|task| {
                    if find && !same_package {
                        Cow::Owned(format!("{} · {}", task.package, task.name))
                    } else {
                        Cow::Borrowed(task.name.as_str())
                    }
                })
                .collect();
            let labels: Vec<_> = names
                .iter()
                .zip(&choices)
                .map(|(name, task)| (name.as_ref(), task.body.as_str()))
                .collect();
            let heading_accent = if find && same_package {
                choices[0].package.len()
            } else {
                0
            };
            let selection = picker::select_scripts(&heading, heading_accent, &labels)?;
            let Some(&index) = selection.first() else {
                return Ok(130);
            };
            choices[index]
        }
    };
    let mut shortcut = vec![command.into()];
    if find && (package_argument || task.dir != cwd) && !task.package.is_empty() {
        shortcut.push(task.package.clone());
    }
    shortcut.push(task.name.clone());
    shortcut.extend(args.iter().cloned());
    history::record(&shortcut, false);
    let mut child = Vec::new();
    if !matches!(tool, "yarn" | "make") {
        child.push("run".into());
    }
    let workspace_task = find && task.dir != workspace && matches!(tool, "pnpm" | "yarn");
    if workspace_task {
        if tool == "yarn" {
            child.push("workspace".into());
        } else {
            child.push("--filter".into());
        }
        child.push(task.package.clone());
    }
    if tool == "yarn" {
        child.push("run".into());
    }
    child.push(task.name.clone());
    if args.first().is_some_and(|arg| arg == "--") {
        args.remove(0);
    }
    if tool == "npm" && !args.is_empty() {
        child.push("--".into());
    }
    child.extend(args.iter().cloned());
    let directory = if workspace_task { workspace } else { &task.dir };
    let status = run(tool, &child, directory)?;
    if tool != "pnpm" || !pnpm_needs_npm(status, directory, false) {
        return Ok(status);
    }
    let mut fallback = vec!["run".into(), task.name.clone()];
    if !args.is_empty() {
        fallback.push("--".into());
        fallback.extend(args);
    }
    run("npm", &fallback, &task.dir)
}

fn legacy_script_match(name: &str, request: &str) -> bool {
    name.char_indices().any(|(start, _)| {
        let mut name = name[start..].chars();
        request.chars().enumerate().all(|(index, needle)| {
            if index == 0 {
                name.next() == Some(needle)
            } else {
                for ch in name.by_ref() {
                    if ch == needle {
                        return true;
                    }
                    if !ch.is_ascii_alphanumeric() && !"_-$.:".contains(ch) {
                        break;
                    }
                }
                false
            }
        })
    })
}

fn run_file(command: &str, cwd: &Path, request: &str, args: &[String]) -> Result<Option<i32>> {
    let path = Path::new(request);
    let extension = path.extension().and_then(|ext| ext.to_str());
    let target = ["js", "ts", "mjs", "cjs", "py", "rs"]
        .into_iter()
        .find_map(|ext| {
            let candidate = match extension {
                Some(suffix) if suffix == ext => cwd.join(path),
                None if !request.is_empty() && ext != "rs" => cwd.join(path.with_extension(ext)),
                None if ext == "py" => cwd.join("main.py"),
                _ => return None,
            };
            if candidate.is_file() {
                return Some((candidate, ext));
            }
            let index = cwd.join(path).join(format!("index.{ext}"));
            (extension.is_none() && !request.is_empty() && index.is_file()).then_some((index, ext))
        });
    let Some((file, extension)) = target else {
        return Ok(None);
    };
    let file = file
        .strip_prefix(cwd)
        .unwrap_or(&file)
        .to_string_lossy()
        .into_owned();
    let child = std::iter::once(file.clone())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>();
    let shortcut = std::iter::once(command.into())
        .chain(child.iter().cloned())
        .collect::<Vec<_>>();
    if extension == "rs" {
        let tmp = tempfile::tempdir()?;
        let binary = tmp
            .path()
            .join(if cfg!(windows) { "main.exe" } else { "main" });
        let binary = binary.to_str().ok_or("Invalid binary path")?;
        let status = run("rustc", &[file, "-o".into(), binary.into()], cwd)?;
        if status != 0 {
            return Ok(Some(status));
        }
        history::record(&shortcut, false);
        return run(binary, args, cwd).map(Some);
    }
    let executable = match extension {
        "ts" => ["bun", "esno", "tsx"]
            .into_iter()
            .find(|name| find_program(name).is_some())
            .ok_or("No TypeScript executor found. Install bun, esno, or tsx.")?,
        "py" if find_program("python3").is_none() => "python",
        "py" => "python3",
        _ => "node",
    };
    history::record(&shortcut, false);
    run(executable, &child, cwd).map(Some)
}
