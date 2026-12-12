"""Exercise the npm shim and native picker through a real Unix pseudo-terminal."""

import fcntl
import json
import os
from pathlib import Path
import platform
import pty
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time


class Terminal:
    def __init__(self, args, cwd, env, status=0):
        self.master, self.slave = pty.openpty()
        self.resize(24, 100)
        self.original = termios.tcgetattr(self.slave)
        self.status = status
        self.child = subprocess.Popen(
            args, cwd=cwd, env=env, stdin=self.slave,
            stdout=self.slave, stderr=self.slave,
        )

    def resize(self, rows, columns):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))

    def read_until(self, marker):
        deadline = time.monotonic() + 10
        output = b""
        while marker not in output:
            remaining = max(0, deadline - time.monotonic())
            if not select.select([self.master], [], [], remaining)[0]:
                raise AssertionError(f"Expected {marker!r}, got {output[-3000:]!r}")
            output += os.read(self.master, 65536)
        return output

    def send(self, data):
        os.write(self.master, data)

    def __enter__(self):
        return self

    def __exit__(self, kind, _value, _traceback):
        try:
            if kind is None:
                assert self.child.wait(timeout=10) == self.status
                assert termios.tcgetattr(self.slave) == self.original
        finally:
            if self.child.poll() is None:
                self.child.kill()
                self.child.wait()
            os.close(self.master)
            os.close(self.slave)


def main():
    repo = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="pi-terminal-") as path:
        root = Path(path)
        test_env = {
            **os.environ, "CI": "", "PI_Lang": "en", "TERM": "xterm-256color", "HOME": path,
            "SHELL": "/bin/bash", "BASH_VERSION": "5", "CCOMMAND_NO_HISTORY": "1",
            "PI_AUTO_INIT": "1", "PI_NO_AUTO_INIT": "1",
            "XDG_CONFIG_HOME": str(root / "config"),
        }
        for name in ("FISH_VERSION", "ZSH_VERSION", "PRUN_NO_AUTO_INIT", "NO_COLOR", "CCOMMAND_NO_MOUSE"):
            test_env.pop(name, None)
        test_env.pop("PRUN_BIN", None)
        package = {
            "name": "terminal-smoke",
            "scripts": {
                "alpha": "echo alpha-started",
                "中文-task": """node -e "console.log(['terminal','selection','ok'].join('-'))" """.strip(),
                "omega": "echo omega-started",
            },
            "dependencies": {"alpha": "1.0.0"},
            "devDependencies": {"omega": "2.0.0"},
        }
        (root / "package.json").write_text(json.dumps(package, ensure_ascii=False))
        (root / "package-lock.json").touch()

        for key in (b"\x1b", b"\x03"):
            with Terminal(["node", repo / "prun.mjs"], root, test_env, status=130) as terminal:
                terminal.read_until(b"Esc Cancel")
                terminal.send(key)
        assert not (root / ".bashrc").exists()
        with Terminal(["node", repo / "prun.mjs"], root, test_env, status=143) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.child.send_signal(signal.SIGTERM)
            terminal.read_until(b"\x1b[?1049l")

        arch = {"aarch64": "arm64", "arm64": "arm64", "x86_64": "x64"}[platform.machine()]
        native = repo / "dist" / f"{platform.system().lower()}-{arch}" / "pi-native"
        previous_mask = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGWINCH})
        try:
            terminal = Terminal([native, "prun"], root, test_env, status=-signal.SIGHUP)
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, previous_mask)
        with terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.child.send_signal(signal.SIGHUP)
            terminal.read_until(b"\x1b[?1049l")

        relocated = root.resolve() / "PI_BIN_PLACEHOLDER" / native.name
        relocated.parent.mkdir()
        shutil.copy2(native, relocated)
        hook = subprocess.check_output([relocated, "prun", "--init", "bash"], env=test_env, text=True)
        shell = subprocess.check_output(
            ["bash", "-O", "expand_aliases", "-c",
             'alias pfind="echo alias-kept"\n'
             'eval "$HOOK" && [[ "$__PRUN_NATIVE_BIN" == "$EXPECTED_NATIVE" ]] && pfind'],
            env={**test_env, "HOOK": hook, "EXPECTED_NATIVE": str(relocated)}, text=True,
        )
        assert shell == "alias-kept\n"

        with Terminal([native, "prun"], root, test_env) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.resize(12, 60)
            terminal.child.send_signal(signal.SIGWINCH)
            terminal.read_until(b"\x1b[12;1H3/3")
            terminal.send("\x1b[200~中文\x1b[201~".encode())
            redraw = terminal.read_until(b"1/3")
            assert b"\x1b[48;5;94m\x1b[38;5;223m\x1b[1m" + "中文".encode() in redraw
            assert b"\x1b[48;5;235m\x1b[38;5;230m-task" in redraw
            assert b"omega-started" not in redraw
            terminal.send(b"\r")
            terminal.read_until(b"terminal-selection-ok\r\n")

        with Terminal(["node", repo / "prun.mjs"], root, {**test_env, "NO_COLOR": "1"}, status=130) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.send("中文".encode())
            redraw = terminal.read_until(b"1/3")
            assert "› 中文-task".encode() in redraw
            assert b"\x1b[48;5;94m" not in redraw
            terminal.send(b"\x03")

        with Terminal(["node", repo / "prun.mjs"], root, test_env, status=130) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.send(b"\x1b[<65;5;5M")
            terminal.read_until(b"\x1b[38;5;230m" + "中文-task".encode())
            terminal.send(b"zzzz")
            terminal.read_until(b"No matches")
            terminal.send(b"\r")
            terminal.read_until(b"\x07")
            terminal.send(b"\x03")

        with Terminal([native, "prun"], root, test_env, status=130) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.send(b"\x1b[200~omega-started\x1b[201~")
            frame = terminal.read_until(b"1/3")
            assert b"\x1b[48;5;94m\x1b[38;5;223m\x1b[1momega-started" in frame
            terminal.send(b"\x15")
            terminal.read_until(b"3/3")
            terminal.resize(4, 32)
            terminal.child.send_signal(signal.SIGWINCH)
            terminal.read_until(b"\x1b[4;1H3/3")
            terminal.send(b"\x1b[B")
            terminal.read_until(b"\x1b[38;5;230m" + "中文-task".encode())
            terminal.send(b"\x03")

        with Terminal(["node", repo / "pfind.mjs"], root, {**test_env, "PI_NO_AUTO_INIT": "0"}, status=130) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.send(b"\x03")
        assert 'eval "$(prun --init bash)"' in (root / ".bashrc").read_text()

        stub = root / "npm"
        stub.write_text("""#!/bin/sh
if [ "$1" = view ]; then echo '"3.0.0"'; exit; fi
printf '%s\\n' "$*" >> installs
""")
        stub.chmod(0o755)
        install_env = {**test_env, "PATH": f"{root}{os.pathsep}{test_env['PATH']}"}
        with Terminal(["node", repo / "pil.mjs"], root, install_env) as terminal:
            terminal.read_until(b"Space Select")
            terminal.send(b"omea\x1b[Dg")
            terminal.read_until(b"> omega")
            terminal.send(b"\x03")

        hint = root / "history"
        history_env = {**install_env, "CCOMMAND_NO_HISTORY": "0", "CCOMMAND_HISTORY_HINT": str(hint)}
        history_env.pop("NO_HISTORY", None)
        with Terminal(["node", repo / "pil.mjs"], root, history_env) as terminal:
            terminal.read_until(b"Space Select")
            terminal.send(b" \x1b[B \r")
            terminal.read_until("omega 2.0.0 → 3.0.0".encode())
        assert set((root / "installs").read_text().splitlines()) == {
            "install alpha@latest", "install omega@latest -D",
        }
        assert hint.read_text().endswith("\tpil alpha -S omega -D\n")

        (root / "package-lock.json").unlink()
        (root / "pnpm-workspace.yaml").write_text("packages: [packages/*]\n")
        workspace_package = root / "packages/web"
        workspace_package.mkdir(parents=True)
        (workspace_package / "package.json").write_text(json.dumps({
            "name": "@sample/web", "scripts": {"dev": "echo dev", "build": "echo build"},
        }))
        pnpm = root / "pnpm"
        pnpm.write_text("#!/bin/sh\nprintf '<%s>\\n' \"$@\" > child-argv\n")
        pnpm.chmod(0o755)
        direct = root / ".bash_history"
        direct.write_text("echo keep\npfind @sample/web dev --args 'two words'\n")
        history_env.update({"CCOMMAND_DIRECT_HISTORY": "1", "HISTFILE": str(direct)})
        history_env.pop("HISTTIMEFORMAT", None)
        with Terminal(["node", repo / "pfind.mjs", "--args", "two words"], root, history_env) as terminal:
            terminal.read_until(b"1/1")
            terminal.send(b"\r")
            frame = terminal.read_until(b"2/2")
            assert frame.count(b"@sample/web") == 1
            assert b"\x1b[38;5;179m@sample/web\x1b[39m" in frame
            assert b"Select a script" in frame
            assert b"\x1b[4;1H" in frame and b"  echo dev" in frame
            terminal.send(b"\r")
        assert (root / "child-argv").read_text().splitlines() == [
            "<run>", "<--filter>", "<@sample/web>", "<dev>", "<--args>", "<two words>",
        ]
        assert hint.read_text().endswith("\tpfind @sample/web dev --args 'two words'\n")
        assert direct.read_text().splitlines() == [
            "echo keep", "pfind @sample/web dev --args 'two words'",
        ]
        pnpm.write_text("#!/bin/sh\nsleep .2\nprintf 'child-output\\n'\n")
        progress_env = {**history_env, "PI_COLOR": "red", "PI_SPINNER": "line", "PI_SILENT": "false"}
        with Terminal(["node", repo / "pi.mjs", "alpha"], root, progress_env) as terminal:
            frame = terminal.read_until(b"-\x1b[0m Installing dependencies")
            assert b"\x1b[38;5;9m" in frame
            terminal.read_until(b"child-output")
        with Terminal(["node", repo / "pi.mjs", "alpha"], root, {**progress_env, "PI_SILENT": "true"}) as terminal:
            assert b"Installing dependencies" not in terminal.read_until(b"child-output")

        (root / "bun.lock").touch()
        with Terminal(["node", repo / "pi.mjs", "--choose-tool"], root, test_env) as terminal:
            terminal.read_until(b"Esc Cancel")
            terminal.send(b"bun")
            terminal.read_until(b"> bun")
            terminal.send(b"\r")
        data = json.loads((root / "config/pi/workspace-tools.json").read_text())
        assert next(iter(data["workspaces"].values())) == "bun"


if __name__ == "__main__":
    main()
