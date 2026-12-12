use crate::{picker, Result};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

const TOOLS: [(&str, &[&str]); 4] = [
    ("pnpm", &["pnpm-workspace.yaml", "pnpm-lock.yaml"]),
    ("yarn", &["yarn.lock", ".yarnrc.yml"]),
    ("bun", &["bun.lock", "bun.lockb"]),
    ("npm", &["package-lock.json", "npm-shrinkwrap.json"]),
];

pub fn supported(tool: &str) -> bool {
    TOOLS.iter().any(|(name, _)| *name == tool)
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

pub fn config_home() -> PathBuf {
    let variable = if cfg!(windows) {
        "APPDATA"
    } else {
        "XDG_CONFIG_HOME"
    };
    env::var_os(variable).map(PathBuf::from).unwrap_or_else(|| {
        if cfg!(windows) {
            home().join("AppData/Roaming")
        } else {
            home().join(".config")
        }
    })
}

pub fn ancestor(cwd: &Path, name: &str) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(name).is_file())
        .map(Path::to_path_buf)
}

#[derive(Default)]
pub struct Flags {
    pub choose: bool,
    pub preferred: Option<String>,
    pub forget: bool,
    pub forget_only: bool,
    pub inspect: bool,
    pub list: bool,
    pub json: bool,
}

pub fn detected(cwd: &Path) -> String {
    if let Some(manager) = ancestor(cwd, "package.json")
        .and_then(|dir| read_json(&dir.join("package.json")))
        .and_then(|pkg| {
            let spec = pkg["packageManager"].as_str()?;
            let name = spec.split('@').next()?.trim_start_matches(['~', '^']);
            (!name.is_empty()).then(|| name.to_owned())
        })
    {
        return manager;
    }
    if cwd.join("bun.lockb").is_file() {
        return "bun".into();
    }
    TOOLS
        .iter()
        .find_map(|(tool, indicators)| {
            cwd.ancestors()
                .any(|dir| indicators.iter().any(|name| dir.join(name).is_file()))
                .then_some(*tool)
        })
        .unwrap_or_else(|| {
            if cwd.join("lerna.json").is_file() {
                "yarn"
            } else {
                "npm"
            }
        })
        .into()
}

pub fn resolve(cwd: &Path, flags: &Flags) -> Result<Option<String>> {
    let candidates: Vec<_> = TOOLS
        .iter()
        .filter_map(|(tool, indicators)| {
            let root = cwd
                .ancestors()
                .find(|dir| indicators.iter().any(|name| dir.join(name).is_file()))?;
            let indicators: Vec<_> = indicators
                .iter()
                .filter(|name| root.join(name).is_file())
                .collect();
            Some((*tool, root, indicators))
        })
        .collect();
    let detected = detected(cwd);
    let detected = if detected == "npm" && candidates.len() == 1 {
        candidates[0].0
    } else {
        &detected
    };
    let config = config_home().join("pi/workspace-tools.json");
    let mut preferences = read_json(&config)
        .and_then(|value| value["workspaces"].as_object().cloned())
        .unwrap_or_default();
    let stored_key = preferences
        .keys()
        .filter(|key| cwd.starts_with(key))
        .max_by_key(|key| key.len())
        .cloned();
    let key = match candidates.first() {
        Some(first) if candidates.iter().all(|candidate| candidate.1 == first.1) => {
            first.1.to_string_lossy().into_owned()
        }
        None => stored_key
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().into_owned()),
        _ => cwd.to_string_lossy().into_owned(),
    };
    let eligible = |tool: &str| candidates.iter().any(|candidate| candidate.0 == tool);
    let mut dirty = false;
    if flags.forget {
        let forget_key = if !flags.choose && (flags.inspect || flags.forget_only) {
            stored_key.as_deref().unwrap_or(&key)
        } else {
            &key
        };
        let removed = preferences.remove(forget_key).is_some();
        dirty |= removed;
        if !flags.choose && !flags.json {
            println!(
                "{}",
                if removed {
                    "Cleared the saved package-manager choice for this workspace."
                } else {
                    "No saved package-manager choice was found for this workspace."
                }
            );
        }
    }
    if preferences
        .get(&key)
        .and_then(Value::as_str)
        .is_some_and(|tool| !eligible(tool))
    {
        preferences.remove(&key);
        dirty = true;
    }
    let mut selection = flags.preferred.clone();
    if let Some(tool) = &selection {
        if !candidates.is_empty() && !eligible(tool) {
            return Err(format!("{tool} cannot be selected directly here.").into());
        }
    }
    let saved = preferences.get(&key).and_then(Value::as_str);
    let default = env::var("PI_DEFAULT").ok().filter(|tool| !tool.is_empty());
    let mut source = "detected-tool";
    let mut tool = None;
    if selection.is_none() {
        if !flags.choose && saved.is_some() {
            source = "saved-preference";
            tool = saved.map(str::to_owned);
        } else if candidates.len() <= 1 {
            let fallback = default.as_deref().filter(|_| detected == "npm");
            source = if fallback.is_some() {
                "env-default"
            } else if candidates.is_empty() {
                "detected-tool"
            } else {
                "single-candidate"
            };
            tool = Some(fallback.unwrap_or(detected).into());
        } else if let Some(preferred) = default
            .as_deref()
            .filter(|name| !flags.choose && eligible(name))
        {
            source = "env-default";
            tool = Some(preferred.into());
        } else if !picker::interactive() {
            source = "non-interactive-fallback";
            tool = Some(
                if eligible(detected) {
                    detected
                } else {
                    candidates[0].0
                }
                .into(),
            );
        } else if (flags.choose || !flags.inspect) && !flags.forget_only {
            let labels: Vec<_> = candidates
                .iter()
                .map(|(name, root, indicators)| {
                    format!(
                        "{name}   {}   {}",
                        root.display(),
                        indicators
                            .iter()
                            .map(|name| **name)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .collect();
            let prompt = if picker::zh() {
                "请选择当前 workspace 的包管理器"
            } else {
                "Choose a package manager for this workspace"
            };
            selection = picker::select(prompt, &labels, picker::Mode::Single)?
                .first()
                .map(|&index| candidates[index].0.into());
        }
    }
    if let Some(selected) = selection {
        preferences.insert(key, json!(selected));
        if !flags.json {
            println!("This workspace now uses {selected}, and the choice has been saved.");
        }
        source = "saved-preference";
        tool = Some(selected);
        dirty = true;
    }
    if dirty {
        let parent = config.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, &json!({"version": 1, "workspaces": preferences}))?;
        writeln!(file)?;
        file.persist(config)?;
    }

    if flags.inspect {
        let mut status = json!({
            "status": if tool.is_some() { "resolved" } else { "needs-selection" },
            "detected": detected,
            "candidates": candidates.iter().map(|(tool, root, indicators)| {
                json!({"tool": tool, "root": root, "indicators": indicators})
            }).collect::<Vec<_>>(),
        });
        let label = match source {
            "saved-preference" => "saved workspace choice",
            "env-default" => "PI_DEFAULT fallback",
            "single-candidate" => "single detected package-manager indicator",
            "non-interactive-fallback" => "non-interactive fallback",
            _ => "environment auto-detection",
        };
        if let Some(tool) = &tool {
            status["tool"] = json!(tool);
            status["source"] = json!(source);
            status["sourceLabel"] = json!(label);
        }
        if flags.json {
            println!("{}", serde_json::to_string_pretty(&status)?);
        } else {
            if let Some(tool) = &tool {
                println!("This workspace uses {tool} as the package manager.\nSource: {label}");
            } else {
                println!("Multiple package-manager indicators found. Run pi --choose-tool to save a choice.");
            }
            if flags.list {
                for (tool, root, indicators) in &candidates {
                    println!(
                        "- {tool}\n  root: {}\n  indicators: {}",
                        root.display(),
                        indicators
                            .iter()
                            .map(|name| **name)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
        }
    }
    Ok(tool)
}

pub fn install_flags(tool: &str, cwd: &Path, args: &mut Vec<String>) {
    let workspace = match tool {
        "pnpm" => ancestor(cwd, "pnpm-workspace.yaml"),
        "yarn" => cwd
            .ancestors()
            .find(|dir| {
                read_json(&dir.join("package.json")).is_some_and(|pkg| !pkg["workspaces"].is_null())
            })
            .map(Path::to_path_buf),
        _ => None,
    };
    let mut positional = false;
    args.retain_mut(|arg| {
        if arg == "--" {
            positional = true;
        }
        if positional {
            return true;
        }
        *arg = match (tool, arg.as_str(), workspace.as_deref()) {
            ("pnpm", "-w" | "-W", Some(_)) => "-w",
            ("yarn", "-w" | "-W", Some(_)) => "-W",
            ("pnpm", "-Dw" | "-DW", Some(_)) => "-Dw",
            ("yarn", "-Dw" | "-DW", Some(_)) => "-DW",
            ("pnpm" | "yarn", "-w" | "-W", None) => return false,
            ("pnpm" | "yarn", "-Dw" | "-DW", None) => "-D",
            (_, "-d", _) => "-D",
            _ => return true,
        }
        .into();
        true
    });
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let flags = &mut args[..separator];
    if workspace.as_deref() == Some(cwd)
        && !flags.is_empty()
        && !flags
            .iter()
            .any(|arg| matches!(arg.as_str(), "-w" | "-W" | "-Dw" | "-DW"))
    {
        let (workspace, dev) = if tool == "pnpm" {
            ("-w", "-Dw")
        } else {
            ("-W", "-DW")
        };
        if let Some(arg) = flags.iter_mut().find(|arg| *arg == "-D") {
            *arg = dev.into();
        } else {
            args.insert(separator, workspace.into());
        }
    }
}
