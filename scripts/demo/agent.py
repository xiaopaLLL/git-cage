"""Local stand-ins for the three CLIs in the README recording."""
import os
from pathlib import Path
import subprocess
import sys
import time

# The third patch deliberately mishandles the boundary tested by the fixture.
patches = {
    "codex": """        let age = now.saturating_sub(self.created);
        (age < self.ttl).then_some(self.value)""",
    "claude": """        let expires = self.created.saturating_add(self.ttl);
        if now >= expires {
            return None;
        }
        Some(self.value)""",
    "gemini": """        let age = now.saturating_sub(self.created);
        (age <= self.ttl).then_some(self.value)""",
}


def main():
    agent = os.environ["CAGE_RACE_AGENT"]
    path = Path("src/lib.rs")
    source = path.read_text()
    if "pub struct Entry" not in source or os.environ["CAGE_TASK_ID"] != f"ttl-{agent}":
        sys.exit("Expected the disposable TTL fixture")

    print("\033[1;36mLocal simulation\033[0m  · ", sys.argv[1], "\n")
    print("\033[1;34mRead\033[0m   src/lib.rs")
    print(source.rstrip(), "\n")
    time.sleep(1)
    print("\033[1;34mRead\033[0m   tests/expiry.rs")
    for line in Path("tests/expiry.rs").read_text().splitlines():
        if "assert_eq!" in line:
            print(line)
    time.sleep(1.5 + list(patches).index(agent) * 0.6)
    print("\n\033[1;33mEdit\033[0m   src/lib.rs\n")
    path.write_text(source.replace("        Some(self.value)", patches[agent])
                    .replace("_now: u64", "now: u64"))
    subprocess.run(["git", "diff", "--color=always", "--unified=1"], check=True)
    time.sleep({"codex": 1.7, "claude": 2.9, "gemini": 3.9}[agent])
    print("\n\033[1;32mDone\033[0m   Updated Entry::get")


if __name__ == "__main__":
    main()
