use anyhow::Result;

fn main() -> Result<()> {
    // Intercept the hidden Linux Landlock trampoline before normal CLI parsing.
    let mut args = std::env::args_os();
    let _bin = args.next();
    if let Some(first) = args.next() {
        if first == "__sandbox-exec" {
            let rest: Vec<std::ffi::OsString> = args.collect();
            return git_cage::sandbox::run_sandbox_exec_trampoline(&rest);
        }
        if first == "__worker" {
            let rest: Vec<std::ffi::OsString> = args.collect();
            return git_cage::runner::worker::run_worker_command(&rest);
        }
    }

    git_cage::cli::run_cli()
}
