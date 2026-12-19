use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--version" {
        if env::var_os("TEST_GLIBC_WARNING").is_some() {
            eprintln!("weak version GLIBC_2.39 not found");
        }
        println!("cage 0.2.0");
        return Ok(());
    }
    let arg = |name: &str| {
        args.windows(2)
            .find(|pair| pair[0] == name)
            .map(|pair| pair[1].clone())
    };
    assert_eq!(args[0], "install");
    assert_eq!(
        arg("--git"),
        Some("https://github.com/xiaopaLLL/git-cage".into())
    );
    assert_eq!(arg("--branch"), Some("main".into()));
    assert!(args.iter().any(|a| a == "--locked"));
    let bin = PathBuf::from(arg("--root").ok_or(io::ErrorKind::InvalidInput)?).join("bin");
    fs::create_dir_all(&bin)?;
    fs::copy(
        env::var_os("TEST_CAGE").ok_or(io::ErrorKind::InvalidInput)?,
        bin.join(format!("cage{}", env::consts::EXE_SUFFIX)),
    )?;
    Ok(())
}
