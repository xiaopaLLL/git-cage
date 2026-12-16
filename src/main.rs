use anyhow::Result;

fn main() -> Result<()> {
    // Hidden trampoline subcommand `__sandbox-exec` will be intercepted here in M4.
    let mut args = std::env::args_os();
    let _bin = args.next();
    if let Some(first) = args.next() {
        if first == "__sandbox-exec" {
            let rest: Vec<std::ffi::OsString> = args.collect();
            return git_cage::sandbox::run_sandbox_exec_trampoline(&rest);
        }
    }

    git_cage::cli::run_cli()
}
