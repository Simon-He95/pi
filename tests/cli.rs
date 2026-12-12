use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

fn invoke(dir: &Path, command: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pi-native"))
        .current_dir(dir)
        .env("HOME", dir)
        .env("APPDATA", dir.join("config"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("CCOMMAND_HISTORY_HINT", dir.join("hint"))
        .env("SHELL", "/bin/bash")
        .env_remove("PI_DEFAULT")
        .env_remove("PRUN_BIN")
        .env_remove("CCOMMAND_NO_HISTORY")
        .env_remove("NO_HISTORY")
        .arg(command)
        .args(args)
        .output()
        .unwrap()
}

fn output(result: Output) -> String {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

fn status(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&output(invoke(dir, "pi", args))).unwrap()
}

#[test]
fn detects_the_manager_declared_in_package_json_without_a_lockfile() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("package.json"),
        r#"{"packageManager":"yarn@4.3.0"}"#,
    )
    .unwrap();
    let declared = status(root, &["--show-tool", "--json"]);
    assert_eq!(declared["tool"], "yarn");
    assert_eq!(declared["source"], "detected-tool");

    fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
    fs::write(root.join("bun.lock"), "").unwrap();
    let fallback = status(root, &["--show-tool", "--json"]);
    assert_eq!(fallback["detected"], "yarn");
    assert_eq!(fallback["tool"], "pnpm");
}

#[test]
fn uses_legacy_precedence_for_conflicting_lockfiles_and_localizes_inspection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    let unconfirmed = status(root, &["--choose-tool=bun", "--show-tool", "--json"]);
    assert_eq!(unconfirmed["tool"], "npm");
    assert_eq!(unconfirmed["source"], "detected-tool");
    fs::write(root.join("package-lock.json"), "").unwrap();
    fs::write(root.join("bun.lock"), "").unwrap();
    let snapshot = status(root, &["--show-tool", "--json"]);
    assert_eq!(snapshot["detected"], "npm");
    assert_eq!(snapshot["tool"], "npm");
    fs::write(root.join("bun.lockb"), "").unwrap();
    assert_eq!(status(root, &["--show-tool", "--json"])["tool"], "bun");
    fs::remove_file(root.join("bun.lock")).unwrap();
    fs::remove_file(root.join("bun.lockb")).unwrap();
    fs::write(root.join("lerna.json"), "{}").unwrap();
    assert_eq!(status(root, &["--show-tool", "--json"])["tool"], "yarn");

    let localized = Command::new(env!("CARGO_BIN_EXE_pi-native"))
        .current_dir(root)
        .env("APPDATA", root.join("config"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env_remove("PI_DEFAULT")
        .env("PI_Lang", "zh")
        .args(["pi", "--show-tool", "--json"])
        .output()
        .unwrap();
    let localized: Value = serde_json::from_str(&output(localized)).unwrap();
    assert_eq!(localized["sourceLabel"], "当前只检测到一种包管理器标记");
}

#[test]
fn resolves_saves_forgets_and_removes_stale_workspace_choices() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("pnpm-workspace.yaml"), "").unwrap();
    fs::write(root.join("bun.lock"), "").unwrap();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    let snapshot = status(root, &["--list-tools", "--json"]);
    assert_eq!(snapshot["source"], "non-interactive-fallback");
    assert_eq!(snapshot["tool"], "pnpm");
    assert_eq!(
        snapshot["candidates"][0]["indicators"],
        json!(["pnpm-workspace.yaml"])
    );
    assert_eq!(snapshot["candidates"][1]["tool"], "bun");
    let picked = status(root, &["--choose-tool", "bun", "--show-tool", "--json"]);
    assert_eq!(picked["source"], "saved-preference");
    assert!(output(invoke(&nested, "pi", &["--show-tool", "--json"]))
        .contains("only available for package-manager selection in Node projects"));
    fs::write(nested.join("package.json"), "{}").unwrap();
    // Invoke from a child in the same workspace with the original configuration directory.
    let child = Command::new(env!("CARGO_BIN_EXE_pi-native"))
        .current_dir(&nested)
        .env("APPDATA", root.join("config"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .args(["pi", "--show-tool", "--json"])
        .output()
        .unwrap();
    let child: Value = serde_json::from_str(&output(child)).unwrap();
    assert_eq!(child["tool"], "bun");
    fs::write(nested.join("yarn.lock"), "").unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_pi-native"))
        .current_dir(&nested)
        .env("APPDATA", root.join("config"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .args(["pi", "--forget-tool"])
        .output()
        .unwrap();
    assert!(output(child).contains("Cleared the saved package-manager choice"));
    assert_eq!(status(root, &["--show-tool", "--json"])["tool"], "pnpm");
    output(invoke(root, "pi", &["--choose-tool=bun"]));
    fs::remove_file(root.join("bun.lock")).unwrap();
    let snapshot = status(root, &["--show-tool", "--json"]);
    assert_eq!(snapshot["source"], "single-candidate");
    let saved: Value =
        serde_json::from_slice(&fs::read(root.join("config/pi/workspace-tools.json")).unwrap())
            .unwrap();
    assert_eq!(saved["workspaces"], json!({}));
    for argument in ["--choose-tool=bun", "--choose-tool=invalid"] {
        assert!(!invoke(root, "pi", &[argument]).status.success());
    }
}

#[test]
fn emits_shell_hooks_and_read_only_doctor_diagnostics() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    for (shell, marker) in [
        ("bash", "__prun_sync_history"),
        ("zsh", "add-zsh-hook"),
        ("fish", "function pfind"),
        ("pwsh", "function global:prompt"),
    ] {
        let script = output(invoke(root, "prun", &["--init", shell]));
        assert!(script.contains("PRUN_HOOK_ACTIVE"));
        assert!(script.contains(marker), "{shell}: {script}");
    }
    let direct = output(invoke(root, "prun", &["--init", "bash"]));
    assert!(direct.contains(env!("CARGO_BIN_EXE_pi-native")));
    assert!(direct.contains(r#"command "$__PRUN_NATIVE_BIN" prun "$@""#));
    assert!(direct.contains(r#"command "$__PRUN_NATIVE_BIN" pfind "$@""#));
    let bash = output(invoke(
        root,
        "prun",
        &["--init", "bash", "node '/path with spaces/prun.mjs'"],
    ));
    assert!(bash.contains("local -a cmd=(node '/path with spaces/prun.mjs')"));
    let legacy_ps = output(invoke(root, "prun", &["--init", "powershell"]));
    assert!(legacy_ps.contains(r#"$env:PRUN_HISTORY_SHELL = "powershell""#));
    let pwsh = output(invoke(
        root,
        "prun",
        &[
            "--init",
            "pwsh",
            "node './owner’s PI_NATIVE_PLACEHOLDER/prun.mjs'",
        ],
    ));
    assert!(pwsh.contains("@('node', './owner’’s PI_NATIVE_PLACEHOLDER/prun.mjs')"));
    for command in ["prun", "pfind"] {
        let results = output(invoke(root, command, &["--doctor"]));
        assert!(results.contains("profile exists: no"));
        assert!(results.contains("last hint exists: no"));
    }
    assert!(!root.join(".bashrc").exists());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{env, os::unix::fs::PermissionsExt};

    fn fake(root: &Path, tool: &str, body: &str) {
        let path = root.join(tool);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(root: &Path, cwd: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi-native"));
        command
            .current_dir(cwd)
            .env(
                "PATH",
                format!("{}:{}", root.display(), env::var("PATH").unwrap()),
            )
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("CCOMMAND_HISTORY_HINT", root.join("hint"))
            .env("HOME", root)
            .env("SHELL", "/bin/bash")
            .env_remove("PI_DEFAULT")
            .env_remove("NO_HISTORY")
            .env_remove("CCOMMAND_NO_HISTORY");
        command
    }

    #[test]
    fn rejects_node_mutations_outside_a_package_without_invoking_the_manager() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let parent = root.join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::write(parent.join("package.json"), "{}").unwrap();
        for tool in ["npm", "npx"] {
            fake(root, tool, "touch invoked; exit 99");
        }
        for args in [
            &["pi", "react"][..],
            &["pci", "react"],
            &["pil", "react"],
            &["pio", "react"],
            &["pui", "react"],
            &["pix", "react"],
            &["pinit"],
        ] {
            let result = command(root, &child).args(args).output().unwrap();
            assert_eq!(result.status.code(), Some(1), "{args:?}");
            assert!(String::from_utf8_lossy(&result.stderr).contains("package.json"));
        }
        assert!(!child.join("invoked").exists());
        let result = command(root, &child)
            .args(["prun", "dev"])
            .output()
            .unwrap();
        assert!(output(result).contains("package.json file not found in current directory"));

        fs::write(child.join("package.json"), "{ broken").unwrap();
        let result = command(root, &child)
            .args(["pi", "react"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(!child.join("invoked").exists());
    }

    #[test]
    fn aliases_report_missing_delegates_and_forward_args() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("package.json"), "{}").unwrap();
        let run = |args: &[&str]| {
            command(root, root)
                .env("PATH", root)
                .args(args)
                .output()
                .unwrap()
        };
        for (alias, delegate) in [("pa", "na"), ("pu", "nu")] {
            let missing = run(&[alias]);
            assert_eq!(missing.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&missing.stderr)
                .contains(&format!("`{delegate}` is not installed")));
            fake(root, delegate, "printf '<%s>\\n' \"$@\"");
            assert_eq!(
                output(run(&[alias, "--flag", "two words"])),
                "<--flag>\n<two words>\n"
            );
        }
        fake(root, "npm", "printf '<%s>\\n' \"$@\"");
        assert_eq!(
            output(run(&["pinit"])),
            "Initializing project...\n<init>\n<-y>\n"
        );
    }

    #[test]
    fn normalizes_workspace_flags_and_preserves_child_arguments() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("package.json"),
            r#"{"workspaces":["packages/*"]}"#,
        )
        .unwrap();
        fake(root, "pnpm", "printf '%s\\n' \"$@\"");
        fake(root, "yarn", "printf '%s\\n' \"$@\"");
        fs::write(root.join("pnpm-workspace.yaml"), "packages: [packages/*]").unwrap();
        let nested = root.join("packages/lib");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("package.json"), "{}").unwrap();
        let run = |dir, args: &[&str]| output(command(root, dir).args(args).output().unwrap());
        assert_eq!(
            run(root, &["pi", "name with spaces", "-d"]),
            "add\nname with spaces\n-Dw\n"
        );
        assert_eq!(
            run(nested.as_path(), &["pci", "name", "-d"]),
            "add\nname\n-D\n"
        );
        assert_eq!(
            run(nested.as_path(), &["pio", "name"]),
            "add\nname\n--prefer-offline\n"
        );
        assert_eq!(
            run(nested.as_path(), &["pio", "--ignore-scripts"]),
            "add\n--ignore-scripts\n--prefer-offline\n"
        );
        fs::remove_file(root.join("pnpm-workspace.yaml")).unwrap();
        fs::write(root.join("yarn.lock"), "").unwrap();
        assert_eq!(run(root, &["pi", "name", "-d"]), "add\nname\n-DW\n");
        assert_eq!(run(nested.as_path(), &["pui", "name"]), "remove\nname\n");
    }

    #[test]
    fn latest_groups_run_in_order_and_record_history_before_failed_install() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("package.json"), "{}").unwrap();
        fake(
            root,
            "npm",
            r#"test -s "$CCOMMAND_HISTORY_HINT" || exit 99
if [ "$1" = view ]; then echo '"2.0.0"'; exit; fi
case "$2" in
  slow@latest) sleep 1; touch finished; printf '%s\n' "$@";;
  fast@latest) test -f finished || exit 98; printf '%s\n' "$@"; exit 12;;
esac"#,
        );
        let result = command(root, root)
            .args(["pil", "slow", "-S", "fast", "-D"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(12));
        let data = String::from_utf8(result.stdout).unwrap();
        assert!(data.contains("slow@latest"));
        assert!(data.contains("fast@latest\n-D"));
        assert!(fs::read_to_string(root.join("hint"))
            .unwrap()
            .ends_with("\tpil slow -S fast -D\n"));
    }

    #[test]
    fn incompatible_pnpm_retries_with_npm_but_script_errors_do_not() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"dev":"echo ok"}}"#,
        )
        .unwrap();
        fs::write(root.join("pnpm-workspace.yaml"), "packages: []").unwrap();
        fake(
            root,
            "pnpm",
            r#"echo 'pnpm versions with respective Node.js version support' >&2; exit 7"#,
        );
        fake(root, "npm", r#"printf '<%s>\n' "$@""#);
        let run = |args: &[&str]| command(root, root).args(args).output().unwrap();
        let result = output(run(&["pi", "one", "-d"]));
        assert_eq!(result, "<install>\n<one>\n<-D>\n");
        assert_eq!(
            output(run(&["prun", "d", "--args", "two words"])),
            "<run>\n<dev>\n<-->\n<--args>\n<two words>\n"
        );
        fake(
            root,
            "pnpm",
            r#"case "$1" in --version) echo 10.0.0;; *) exit 7;; esac"#,
        );
        let result = run(&["prun", "dev"]);
        assert_eq!(result.status.code(), Some(7));
        assert!(result.stdout.is_empty());
    }

    #[test]
    fn install_reports_registry_404_and_retries_workspace_conflict_once() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("package.json"), "{}").unwrap();
        fake(
            root,
            "npm",
            "printf 'npm error 404 Not Found - GET registry\\n' >&2; exit 9",
        );
        let run = |args: &[&str]| command(root, root).args(args).output().unwrap();
        let missing = run(&["pi", "missing"]);
        assert_eq!(missing.status.code(), Some(9));
        let stderr = String::from_utf8(missing.stderr).unwrap();
        assert!(stderr.contains("404 Not Found - GET registry"));
        assert!(stderr.contains("Check the package name and version."));

        fs::write(root.join("pnpm-workspace.yaml"), "packages: []").unwrap();
        fake(
            root,
            "pnpm",
            r#"case "$1" in
  --version) echo 10.0.0;;
  install) printf 'ERR_PNPM_NO_MATCHING_VERSION_INSIDE_WORKSPACE  In : No matching version found for @fixture/lib@workspace:2.0.0\n'; exit 6;;
  add) printf '<%s>\n' "$@";;
esac"#,
        );
        let recovered = output(run(&["pi"]));
        assert!(recovered.contains("<add>\n<@fixture/lib@latest>\n<-w>"));
        fake(
            root,
            "pnpm",
            r#"case "$1" in
  --version) echo 10.0.0;;
  install) printf 'ERR_PNPM_NO_MATCHING_VERSION_INSIDE_WORKSPACE  In : No matching version found for --global\n'; exit 6;;
  add) exit 99;;
esac"#,
        );
        assert_eq!(run(&["pi"]).status.code(), Some(6));
    }

    #[test]
    fn scripts_find_workspace_and_respect_history_disable_flags() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let child = root.join("packages/app");
        fs::create_dir_all(&child).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","scripts":{"preview":"echo ok","dev:server":"echo server","dev":"echo dev"}}"#,
        )
        .unwrap();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n  - '{apps,packages}/*'\n  - '!packages/excluded'\n",
        )
        .unwrap();
        fs::create_dir(root.join("packages/excluded")).unwrap();
        fs::write(
            root.join("packages/excluded/package.json"),
            r#"{"name":"excluded","scripts":{"build:web":"echo bad"}}"#,
        )
        .unwrap();
        fs::write(
            child.join("package.json"),
            r#"{"name":"app","scripts":{"build:web":"echo ok"}}"#,
        )
        .unwrap();
        fake(root, "pnpm", "printf '%s\\n' \"$PWD\" \"$@\"");
        let run = |args: &[&str]| {
            output(
                command(root, root)
                    .env("NO_HISTORY", "yes")
                    .env("CCOMMAND_NO_HISTORY", "false")
                    .args(args)
                    .output()
                    .unwrap(),
            )
        };
        assert!(run(&["prun", "prv", "--port", "3000"]).contains("run\npreview\n--port\n3000"));
        assert!(run(&["pfind", "app", "bw"]).contains("run\n--filter\napp\nbuild:web"));
        assert!(run(&["pfind", "build:web"]).contains("run\n--filter\napp\nbuild:web"));
        assert!(run(&["prun", "d", "--args", "two words"])
            .contains("run\ndev:server\n--args\ntwo words\n"));
        assert!(
            run(&["prun", "dev", "--args", "two words"]).contains("run\ndev\n--args\ntwo words\n")
        );
        assert!(run(&["pfind", "app", "bw", "--", "--args", "two words"])
            .contains("run\n--filter\napp\nbuild:web\n--args\ntwo words\n"));
        assert!(!root.join("hint").exists());
        output(
            command(root, root)
                .args(["pfind", "app", "bw"])
                .output()
                .unwrap(),
        );
        assert!(fs::read_to_string(root.join("hint"))
            .unwrap()
            .ends_with("\tpfind app build:web\n"));
    }

    #[test]
    fn pfind_keeps_script_arguments_when_the_script_matches_a_package_prefix() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("package.json"), r#"{"name":"root"}"#).unwrap();
        fs::write(root.join("pnpm-workspace.yaml"), "packages: [packages/*]").unwrap();
        for (name, script) in [("app", "build"), ("build-tools", "test")] {
            let package = root.join("packages").join(name);
            fs::create_dir_all(&package).unwrap();
            fs::write(
                package.join("package.json"),
                json!({"name": name, "scripts": {(script): "echo ok"}}).to_string(),
            )
            .unwrap();
        }
        fake(root, "pnpm", "printf '<%s>\\n' \"$@\"");
        let run = |args: &[&str]| output(command(root, root).args(args).output().unwrap());
        assert_eq!(
            run(&["pfind", "build", "--args", "two words"]),
            "<run>\n<--filter>\n<app>\n<build>\n<--args>\n<two words>\n"
        );
        assert!(fs::read_to_string(root.join("hint"))
            .unwrap()
            .ends_with("\tpfind app build --args 'two words'\n"));
        assert_eq!(
            run(&["pfind", "build", "--", "two words"]),
            "<run>\n<--filter>\n<app>\n<build>\n<two words>\n"
        );
        assert_eq!(
            run(&["pfind", "build-t", "test", "--args", "two words"]),
            "<run>\n<--filter>\n<build-tools>\n<test>\n<--args>\n<two words>\n"
        );
    }

    #[test]
    fn pfind_respects_declared_workspace_boundaries_and_relative_patterns() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","scripts":{"root:only":"echo ok"}}"#,
        )
        .unwrap();
        for (directory, name, script) in [
            ("packages/app", "app", "start:app"),
            ("packages/worker", "worker", "start:worker"),
            ("packages/app/tools", "nested-tools", "start:tools"),
            ("packages/example", "example", "start:example"),
            ("vendor/standalone", "standalone", "start:outside"),
        ] {
            let package = root.join(directory);
            fs::create_dir_all(&package).unwrap();
            fs::write(
                package.join("package.json"),
                json!({"name":name,"scripts":{(script):"echo ok"}}).to_string(),
            )
            .unwrap();
        }
        fake(root, "pnpm", "printf '<%s>\\n' \"$@\"");
        fake(root, "yarn", "printf '<%s>\\n' \"$@\"");
        let run = |script| {
            command(root, root)
                .args(["pfind", script])
                .output()
                .unwrap()
        };
        let workspace = root.join("pnpm-workspace.yaml");
        fs::write(
            &workspace,
            "packages: ['!./packages/example', './packages/*']",
        )
        .unwrap();
        assert_eq!(
            output(run("start:app")),
            "<run>\n<--filter>\n<app>\n<start:app>\n"
        );
        for script in ["start:example", "start:outside"] {
            assert!(!run(script).status.success());
        }
        assert!(!run("start:tools").status.success());
        fs::write(&workspace, "packages: ['packages/*', 'packages/app/**']").unwrap();
        assert_eq!(
            output(run("start:tools")),
            "<run>\n<--filter>\n<nested-tools>\n<start:tools>\n"
        );
        std::os::unix::fs::symlink(root.join("vendor/standalone"), root.join("packages/linked"))
            .unwrap();
        fs::write(&workspace, "packages: ['packages/linked']").unwrap();
        assert!(!run("start:outside").status.success());
        fs::write(
            &workspace,
            "packages: ['!./packages/example', './packages/*']",
        )
        .unwrap();
        let sibling = command(root, &root.join("packages/worker"))
            .args(["pfind", "start:app"])
            .output()
            .unwrap();
        assert_eq!(output(sibling), "<run>\n<--filter>\n<app>\n<start:app>\n");
        fs::write(
            &workspace,
            "packages: ['./packages/+(app|worker)', '!./packages/!(app)']",
        )
        .unwrap();
        assert_eq!(
            output(run("start:app")),
            "<run>\n<--filter>\n<app>\n<start:app>\n"
        );
        assert!(!run("start:worker").status.success());
        fs::write(&workspace, "packages:").unwrap();
        assert!(!run("start:outside").status.success());
        assert!(run("root:only").status.success());

        fs::remove_file(workspace).unwrap();
        fs::write(root.join("yarn.lock"), "").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","workspaces":{"packages":["./packages/*","!./packages/example"]}}"#,
        )
        .unwrap();
        assert_eq!(
            output(run("start:app")),
            "<workspace>\n<app>\n<run>\n<start:app>\n"
        );
        for script in ["start:example", "start:outside"] {
            assert!(!run(script).status.success());
        }
    }

    #[test]
    fn yarn_runs_package_scripts_even_when_they_share_builtin_command_names() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let app = root.join("packages/app");
        fs::create_dir_all(&app).unwrap();
        fs::write(root.join("yarn.lock"), "").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"name":"root","workspaces":["packages/*"],"scripts":{"version":"echo root"}}"#,
        )
        .unwrap();
        fs::write(
            app.join("package.json"),
            r#"{"name":"app","version":"1.0.0","scripts":{"version":"echo app"}}"#,
        )
        .unwrap();
        fake(root, "yarn", "printf '<%s>\\n' \"$@\"");
        let run = |args: &[&str]| output(command(root, root).args(args).output().unwrap());
        assert_eq!(run(&["prun", "version"]), "<run>\n<version>\n");
        assert_eq!(
            run(&["pfind", "app", "version", "--", "--args", "two words"]),
            "<workspace>\n<app>\n<run>\n<version>\n<--args>\n<two words>\n"
        );
    }

    #[test]
    fn writes_replayable_fish_and_powershell_history() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"dev":"echo ok"}}"#,
        )
        .unwrap();
        fs::write(root.join("package-lock.json"), "").unwrap();
        fake(root, "npm", "exit 0");
        let run = |shell, session| {
            output(
                command(root, root)
                    .env("PRUN_HISTORY_SHELL", shell)
                    .env("fish_history", session)
                    .env("XDG_DATA_HOME", root.join("data"))
                    .env("CCOMMAND_DIRECT_HISTORY", "1")
                    .args(["prun", "d", "--flag", r"it's \two words"])
                    .output()
                    .unwrap(),
            )
        };
        run("fish", "pi_test");
        run("fish", "pi_test");
        let hint = fs::read_to_string(root.join("hint")).unwrap();
        assert_eq!(
            hint.trim_end().split_once('\t').unwrap().1,
            r"prun dev --flag 'it\'s \\two words'"
        );
        let file = root.join("data/fish/pi_test_history");
        let raw = fs::read_to_string(&file).unwrap();
        assert_eq!(raw.matches("- cmd:").count(), 1);
        assert!(raw.contains(r"- cmd: prun dev --flag 'it\\'s \\\\two words'"));

        run("fish", "");
        assert_eq!(fs::read_to_string(root.join("hint")).unwrap(), hint);

        run("pwsh", "pi_test");
        let hint = fs::read_to_string(root.join("hint")).unwrap();
        assert_eq!(
            hint.trim_end().split_once('\t').unwrap().1,
            r"prun dev --flag 'it''s \two words'"
        );
        assert_eq!(fs::read_to_string(file).unwrap(), raw);
    }

    #[test]
    fn make_selection_only_runs_declared_phony_targets() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(
            root.join("Makefile"),
            "default:\n\t@true\n.PHONY: build \\\n  test\nbuild:\n\t@true\ntest:\n\t@true\n",
        )
        .unwrap();
        fake(root, "make", "printf '<%s>\\n' \"$@\"");
        let run = |args: &[&str]| command(root, root).args(args).output().unwrap();
        assert_eq!(
            output(run(&["prun", "b", "MODE=debug"])),
            "<build>\n<MODE=debug>\n"
        );
        assert_eq!(output(run(&["prun", "test"])), "<test>\n");
        assert!(!String::from_utf8_lossy(&run(&["prun", "default"]).stdout).contains("<default>"));
    }

    #[test]
    fn dispatches_to_the_nearest_go_or_rust_project() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let go = root.join("go-app");
        let crate_dir = go.join("rust-crate");
        let deep = crate_dir.join("src/nested");
        let go_child = crate_dir.join("go-child");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(&go_child).unwrap();
        fs::write(go.join("go.mod"), "").unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
        fs::write(go_child.join("go.mod"), "").unwrap();
        fs::write(go_child.join("Cargo.toml"), "").unwrap();
        fake(root, "go", "printf '<go:%s>\\n' \"$@\"");
        fake(root, "cargo", "printf '<cargo:%s>\\n' \"$@\"");
        let run = |cwd, args: &[&str]| output(command(root, cwd).args(args).output().unwrap());
        assert_eq!(
            run(&crate_dir, &["pbuild", "--release"]),
            "<cargo:build>\n<cargo:--release>\n"
        );
        assert_eq!(
            run(&deep, &["prun", "--", "two words"]),
            "<cargo:run>\n<cargo:-->\n<cargo:two words>\n"
        );
        assert_eq!(
            run(&go_child, &["pbuild", "./..."]),
            "<go:build>\n<go:./...>\n"
        );
    }

    #[test]
    fn dispatches_go_rust_and_python_without_a_node_package() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        for tool in ["go", "cargo", "python3", "bun"] {
            fake(root, tool, "printf '%s\\n' \"$@\"");
        }
        fs::write(root.join("main.go"), "").unwrap();
        let run = |args: &[&str]| output(command(root, root).args(args).output().unwrap());
        assert_eq!(run(&["prun"]), "run\nmain.go\n");
        assert_eq!(
            run(&["prun", "main.go", "--args", "two words"]),
            "run\nmain.go\n--args\ntwo words\n"
        );
        fs::write(root.join("go.mod"), "").unwrap();
        assert_eq!(run(&["pi"]), "mod\ntidy\n");
        assert_eq!(run(&["prun"]), "run\nmain.go\n");
        assert_eq!(
            run(&["prun", "main.go", "--args", "two words"]),
            "run\nmain.go\n--args\ntwo words\n"
        );
        fs::remove_file(root.join("go.mod")).unwrap();
        fs::remove_file(root.join("main.go")).unwrap();
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("Cargo.toml"), "").unwrap();
        assert_eq!(
            run(&["pbuild", "nested", "--release"]),
            "build\n--manifest-path\nnested/Cargo.toml\n--release\n"
        );
        assert_eq!(
            run(&["prun", "nested", "--", "two words"]),
            "run\n--manifest-path\nnested/Cargo.toml\n--\ntwo words\n"
        );
        fs::write(root.join("example.py"), "").unwrap();
        assert!(run(&["prun", "example", "a b"]).contains("example.py\na b\n"));
        fs::create_dir(root.join("typed")).unwrap();
        fs::write(root.join("typed/index.ts"), "").unwrap();
        assert_eq!(run(&["prun", "typed"]), "typed/index.ts\n");
    }
}
