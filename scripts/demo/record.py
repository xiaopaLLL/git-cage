"""Record a local build in a private tmux server and disposable Git repository."""
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import time

from terminal import export

HERE = Path(__file__).resolve().parent
COMMAND = ('cage run -a codex,claude,gemini --name ttl '
           '-p "Expire cached entries after their TTL" --verify "cargo test" --ui')
SOURCE = """pub struct Entry {
    pub value: &'static str,
    pub created: u64,
    pub ttl: u64,
}

impl Entry {
    pub fn get(&self, _now: u64) -> Option<&str> {
        Some(self.value)
    }
}
"""
TESTS = """use cache::Entry;

#[test]
fn expires_at_deadline() {
    let item = Entry { value: "rust", created: 10, ttl: 5 };
    assert_eq!(item.get(14), Some("rust"));
    assert_eq!(item.get(15), None);
    assert_eq!(item.get(16), None);
}
"""


def record(root, binary):
    repo = root / "cache"
    repo.mkdir()
    (root / "bin").mkdir()
    (root / "bin/cage").symlink_to(binary)
    cargo = subprocess.check_output(["rustup", "which", "cargo"], text=True).strip()
    env = dict(HOME=str(root), PATH=f"{root}/bin:{Path(cargo).parent}:/usr/bin:/bin",
               LANG="C.UTF-8", TERM="xterm-256color", CARGO_NET_OFFLINE="true",
               GIT_CONFIG_NOSYSTEM="1", GIT_PAGER="cat", HISTFILE="/dev/null",
               PS1=r"\[\e[1;32m\]\w \[\e[36m\]($(git branch --show-current))\[\e[0m\] $ ")

    def run(*args):
        return subprocess.check_output(args, cwd=repo, env=env, text=True, timeout=10)

    def tmux(*args):
        return run("tmux", "-S", str(root / "socket"), "-f", "/dev/null", *args)

    if run("cage", "--version").strip() != "cage 0.3.2":
        raise RuntimeError("Build git-cage 0.3.2 before recording")
    run("git", "init", "-q", "-b", "main")
    if Path(run("git", "rev-parse", "--show-toplevel").strip()) != repo:
        raise RuntimeError("Expected an isolated Git repository")
    run("git", "config", "user.name", "Demo")
    run("git", "config", "user.email", "demo@example.invalid")
    (repo / "src").mkdir()
    (repo / "tests").mkdir()
    (repo / "src/lib.rs").write_text(SOURCE)
    (repo / "tests/expiry.rs").write_text(TESTS)
    (repo / "Cargo.toml").write_text('[package]\nname = "cache"\nversion = "0.1.0"\nedition = "2021"\n')
    run("cargo", "generate-lockfile", "--offline")
    # Cargo output must also be ignored in linked worktrees.
    (repo / ".git/info/exclude").write_text("/target/\n")
    (repo / ".cage.toml").write_text("".join(
        f'[adapters.{name}]\nprogram = "python3"\nargs = ["-u", {json.dumps(str(HERE / "agent.py"))}]\n'
        for name in ("codex", "claude", "gemini")))
    run("git", "add", ".")
    run("git", "commit", "-qm", "Add a cache entry and expiry test")
    frames = []
    shots = {}

    def capture():
        return tmux("capture-pane", "-p", "-e").rstrip("\n")

    def screen():
        return tmux("capture-pane", "-p")

    def hold(seconds, shot=None):
        raw = capture()
        if shot:
            shots[shot] = raw
        frames.append([raw, int(seconds * 1000)])

    def wait_for(label, ready, limit=15):
        start = time.monotonic()
        while time.monotonic() - start < limit:
            if ready(screen()):
                print(label, flush=True)
                return
            hold(0.1)
            time.sleep(0.1)
        raise RuntimeError(label + "\n" + screen())

    def send(key):
        tmux("send-keys", key)
        time.sleep(0.18)

    def enter(command):
        # capture-pane omits the shell cursor and trims trailing spaces.
        for end in range(0, len(command) + 3, 3):
            if end:
                tmux("send-keys", "-l", "--", command[end - 3:end])
            expected = " $ " + command[:end]
            deadline = time.monotonic() + 2
            while not screen().rstrip().endswith(expected.rstrip()):
                if time.monotonic() >= deadline:
                    raise RuntimeError("Shell did not echo the command\n" + screen())
            line = capture() + (" " if expected.endswith(" ") else "")
            delay = 400 if not end else 700 if end >= len(command) else 60
            frames.append([line + "\033[94m█\033[0m", delay])
        send("Enter")

    tmux("new-session", "-d", "-x", "130", "-y", "29", "-s", "demo",
         "bash", "--noprofile", "--norc", "-i")
    try:
        wait_for("Shell", lambda s: "~/cache (main) $" in s)
        frames.clear()
        enter(COMMAND)
        wait_for("Dashboard", lambda s: s.count("RUN") == 3 and "assert_eq!" in s)
        hold(1.4, "dashboard")
        wait_for("Overlap", lambda s: "Conflict: src/lib.rs" in s and "+ " in s)
        hold(1.4, "conflict")
        wait_for("Tests", lambda s: s.count("[PASS]") == 2 and "[FAIL]" in s, 35)
        hold(1.3)
        send("j")
        send("v")
        tmux("send-keys", "-N", "16", "j")
        wait_for("Failed boundary check", lambda s: "Failed (exit" in s and "None" in s)
        hold(2.2)
        send("Escape")
        send("k")
        send("D")
        wait_for("Diff", lambda s: "Diff+New" in s and "@@" in s)
        hold(2.6, "diff-view")
        send("Escape")
        send("C")
        hold(0.9)
        send("Enter")
        wait_for("Compare", lambda s: "ttl-codex vs ttl-claude" in s and "@@" in s)
        hold(3, "compare")
        send("Escape")
        send("m")
        wait_for("Accept", lambda s: "Accept task ttl-codex" in s)
        hold(1.6)
        send("s")
        wait_for("Merged", lambda s: "Merged cage/ttl-codex/work" in s)
        hold(0.9)
        enter("git log -2 --oneline --color=always")
        wait_for("Commit", lambda s: "cage: accept ttl-codex (squash)" in s)
        hold(2.5)
        run("cargo", "test", "--offline", "--quiet")
        return frames, shots
    finally:
        tmux("kill-server")
        subprocess.run(["cage", "stop", "--all"], cwd=repo, env=env, check=False)


if __name__ == "__main__":
    cage = Path(sys.argv[1]).resolve(strict=True)
    out = Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory(prefix="cage-demo-") as tmp:
        recorded, screenshots = record(Path(tmp), cage)
    out.mkdir(exist_ok=True, parents=True)
    export(recorded, screenshots, out)
