//! Executable lookup, Windows `.cmd`/`.bat` shim unwrapping, and BatBadBut defense.

use super::CommandSpec;
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

const NPM_TRAMPOLINE_PREFIX: &str = "endlocal & goto #_undefined_# 2>nul || title %comspec% &";

fn is_batch_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

pub(crate) fn find_executable(program: &str, cwd: &Path) -> Result<PathBuf> {
    which::which_in(program, std::env::var_os("PATH"), cwd)
        .with_context(|| format!("Cannot find executable {program}"))
}

pub fn resolve_executable(command: &mut CommandSpec, cwd: &Path) -> Result<()> {
    let resolved = find_executable(&command.program, cwd)?;
    #[cfg(windows)]
    if is_batch_path(&resolved) {
        let content = std::fs::read_to_string(&resolved)
            .with_context(|| format!("Reading batch script {}", resolved.display()))?;
        if let Some((program, mut prefix_args)) =
            parse_windows_cmd_shim(&resolved, &content, |name| find_executable(name, cwd).ok())
        {
            let program = program
                .to_str()
                .with_context(|| {
                    format!(
                        "Resolved executable path {} is not UTF-8",
                        program.display()
                    )
                })?
                .to_owned();
            prefix_args.append(&mut command.args);
            command.program = program;
            command.args = prefix_args;
        } else {
            let comspec = std::env::var("ComSpec")
                .ok()
                .filter(|val| !val.is_empty())
                .unwrap_or_else(|| "cmd.exe".to_owned());
            let wrapped = wrap_windows_batch_command(&resolved, &command.args, &comspec)?;
            command.program = wrapped.program;
            command.args = wrapped.args;
        }
    } else {
        // Pin the checked executable so ConPTY cannot select a different PATHEXT match.
        command.program = resolved
            .to_str()
            .context("Executable path is not UTF-8")?
            .to_owned();
    }
    #[cfg(not(windows))]
    let _ = resolved;
    Ok(())
}

fn strip_leading_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() || !text.is_char_boundary(prefix.len()) {
        return None;
    }
    text[..prefix.len()]
        .eq_ignore_ascii_case(prefix)
        .then_some(&text[prefix.len()..])
}

fn strip_npm_trampoline(line: &str) -> Option<&str> {
    strip_leading_prefix_ci(line, NPM_TRAMPOLINE_PREFIX)
        .map(|rest| rest.trim_start().trim_start_matches('@'))
}

fn parse_set_assignment(rest: &str) -> Option<(&str, &str)> {
    let trimmed = rest.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    let (key, value) = inner.split_once('=')?;
    Some((key.trim_end(), value.trim()))
}

fn extract_inline_prog_assignments(line: &str, prog_candidates: &mut Vec<String>) {
    let lower = line.to_ascii_lowercase();
    let mut search = 0;
    while let Some(pos) = lower[search..].find("set ") {
        let start = search + pos + 4;
        let rest = line[start..].trim_start();
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some(end) = quoted.find('"') {
                if let Some((key, val)) = quoted[..end].split_once('=') {
                    if key.trim_end().eq_ignore_ascii_case("_prog") && !val.trim().is_empty() {
                        prog_candidates.push(val.trim().to_owned());
                    }
                }
                search = line.len() - quoted.len() + end + 1;
                continue;
            }
        } else if let Some(val_start) = strip_leading_prefix_ci(rest, "_prog=") {
            let end = val_start.find([' ', '\t', ')']).unwrap_or(val_start.len());
            let val = val_start[..end].trim();
            if !val.is_empty() {
                prog_candidates.push(val.to_owned());
            }
        }
        search = start;
    }
}

fn classify_line<'a>(line: &'a str, prog_candidates: &mut Vec<String>) -> LineKind<'a> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return LineKind::Boilerplate;
    }
    let body = trimmed.trim_start_matches('@').trim_start();
    if body.is_empty() {
        return LineKind::Boilerplate;
    }
    let lower = body.to_ascii_lowercase();
    if lower == "rem" || lower.starts_with("rem ") || lower.starts_with("rem\t") {
        return LineKind::Boilerplate;
    }
    if lower == "setlocal"
        || lower == "endlocal"
        || lower == ")"
        || lower == "else"
        || lower == "else ("
        || lower.starts_with("else ")
        || lower.starts_with(") else")
        || lower.starts_with("goto ")
        || lower == "exit /b"
        || lower.starts_with("exit /b ")
        || lower.starts_with("call :")
    {
        return LineKind::Boilerplate;
    }
    if let Some(after_echo) = strip_leading_prefix_ci(body, "echo") {
        if after_echo
            .strip_prefix([' ', '\t'])
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("off"))
        {
            return LineKind::Boilerplate;
        }
    }
    if lower.starts_with("if exist ") && lower.contains("node.exe") {
        extract_inline_prog_assignments(body, prog_candidates);
        return LineKind::Boilerplate;
    }
    if let Some(rest) = strip_leading_prefix_ci(body, "set ") {
        if let Some((key, val)) = parse_set_assignment(rest) {
            if key.eq_ignore_ascii_case("dp0") || key.eq_ignore_ascii_case("pathext") {
                return LineKind::Boilerplate;
            }
            if key.eq_ignore_ascii_case("_prog") {
                if !val.is_empty() {
                    prog_candidates.push(val.to_owned());
                }
                return LineKind::Boilerplate;
            }
        }
        return LineKind::Unknown;
    }
    let candidate = strip_npm_trampoline(body).unwrap_or(body);
    if let Some(invocation) = strip_trailing_varargs(candidate) {
        return LineKind::Invocation(invocation);
    }
    LineKind::Unknown
}

enum LineKind<'a> {
    Boilerplate,
    Invocation(&'a str),
    Unknown,
}

fn strip_trailing_varargs(line: &str) -> Option<&str> {
    let trimmed = line.trim_end();
    let without_star = trimmed.strip_suffix("%*")?;
    let last = without_star.chars().next_back()?;
    last.is_ascii_whitespace().then(|| without_star.trim_end())
}

fn tokenize_cmd_line(line: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut token_started = false;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            token_started = true;
            continue;
        }
        if !in_quotes && ch.is_ascii_whitespace() {
            if token_started {
                tokens.push(std::mem::take(&mut current));
                token_started = false;
            }
            continue;
        }
        if !in_quotes && matches!(ch, '&' | '|' | '<' | '>' | '(' | ')' | '^') {
            return None;
        }
        current.push(ch);
        token_started = true;
    }
    if in_quotes {
        return None;
    }
    if token_started {
        tokens.push(current);
    }
    (!tokens.is_empty()).then_some(tokens)
}

fn join_shim_relative(shim_dir: &Path, relative: &str) -> PathBuf {
    let mut path = shim_dir.to_path_buf();
    for segment in relative.split(['\\', '/']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        path.push(segment);
    }
    path
}

fn expand_dp0_token(token: &str, shim_dir: &Path) -> Option<String> {
    let lower = token.to_ascii_lowercase();
    for needle in ["%~dp0", "%dp0%"] {
        if let Some(idx) = lower.find(needle) {
            let prefix = &token[..idx];
            let rest = &token[idx + needle.len()..];
            let joined = join_shim_relative(shim_dir, rest);
            return Some(format!("{prefix}{}", joined.to_str()?));
        }
    }
    Some(token.to_owned())
}

fn has_unexpanded_var(text: &str) -> bool {
    text.contains('%') || text.contains('!')
}

fn path_basename(raw: &str) -> &str {
    raw.rsplit(['\\', '/']).next().unwrap_or(raw)
}

fn is_node_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("node") || name.eq_ignore_ascii_case("node.exe")
}

fn is_js_script(raw: &str) -> bool {
    raw.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("js")
            || ext.eq_ignore_ascii_case("cjs")
            || ext.eq_ignore_ascii_case("mjs")
    })
}

fn resolve_target_program(
    raw_program: &str,
    shim_dir: &Path,
    prog_candidates: &[String],
    find_in_path: &mut impl FnMut(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut resolve = |target: &str| {
        let expanded = expand_dp0_token(target, shim_dir)?;
        if has_unexpanded_var(&expanded) {
            return None;
        }
        let resolved = if expanded.contains(['\\', '/']) {
            Some(PathBuf::from(expanded))
        } else if is_node_name(&expanded) {
            find_in_path("node.exe").or_else(|| find_in_path("node"))
        } else {
            find_in_path(&expanded)
        };
        if let Some(path) = resolved {
            // Unwrapping a command interpreter would bypass batch argument validation.
            let interpreter = path
                .file_stem()
                .is_some_and(|stem| stem.eq_ignore_ascii_case("cmd"));
            if !interpreter && !is_batch_path(&path) && path.is_file() {
                return Some(path);
            }
        }
        None
    };
    if raw_program.eq_ignore_ascii_case("%_prog%") {
        prog_candidates.iter().find_map(|target| resolve(target))
    } else {
        resolve(raw_program)
    }
}

pub fn parse_windows_cmd_shim(
    shim_path: &Path,
    content: &str,
    mut find_in_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<(PathBuf, Vec<String>)> {
    let shim_dir = shim_path.parent()?;
    let mut prog_candidates = Vec::new();
    let mut invocations = Vec::new();
    let mut node_fallback = false;
    for line in content.trim_start_matches('\u{feff}').lines() {
        if invocations.len() == 1 && line.trim().eq_ignore_ascii_case(") else (") {
            node_fallback = true;
        }
        match classify_line(line, &mut prog_candidates) {
            LineKind::Boilerplate => {}
            LineKind::Invocation(invocation) => invocations.push(invocation),
            LineKind::Unknown => return None,
        }
    }
    // pnpm/yarn shims may invoke node once per branch. Never drop a second command.
    if invocations.len() > 1 && !(node_fallback && invocations.len() == 2) {
        return None;
    }
    for invocation in invocations {
        if invocation.contains("%*") {
            continue;
        }
        let Some(tokens) = tokenize_cmd_line(invocation) else {
            continue;
        };
        let (program_token, arg_tokens) = tokens.split_first()?;
        let Some(exe) =
            resolve_target_program(program_token, shim_dir, &prog_candidates, &mut find_in_path)
        else {
            continue;
        };
        let mut args = Vec::with_capacity(arg_tokens.len());
        let mut valid = true;
        for token in arg_tokens {
            let Some(expanded) = expand_dp0_token(token, shim_dir) else {
                valid = false;
                break;
            };
            if has_unexpanded_var(&expanded) {
                valid = false;
                break;
            }
            if is_js_script(&expanded) && !Path::new(&expanded).is_file() {
                valid = false;
                break;
            }
            args.push(expanded);
        }
        if valid {
            return Some((exe, args));
        }
    }
    None
}

// Match portable-pty 0.9 CommandBuilder::append_quoted after token validation.
// Unicode whitespace alone does not cause the PTY to quote shell metacharacters.
fn pty_quotes_token(value: &str) -> bool {
    value.is_empty() || value.contains([' ', '\t', '\x0b'])
}

fn validate_batch_token(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.contains(['\r', '\n', '\0']),
        "Cannot safely pass {label} containing newlines or NUL bytes to a Windows batch script; use a .exe binary or direct node entrypoint instead"
    );
    if value.contains(['"', '%', '!']) {
        bail!(
            "Cannot safely pass {label} containing '\"', '%', or '!' to a Windows batch script (BatBadBut defense); use a .exe binary or direct node entrypoint instead"
        );
    }
    ensure!(
        !(pty_quotes_token(value) && value.ends_with('\\')),
        "Cannot safely pass {label} containing whitespace and a trailing backslash to a Windows batch script (BatBadBut defense); use a .exe binary or direct node entrypoint instead"
    );
    Ok(())
}

fn escape_batch_arg(raw: &str) -> String {
    if pty_quotes_token(raw) {
        return raw.to_owned();
    }
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '^' | '&' | '|' | '<' | '>' | '(' | ')' | ';' | ',' | '='
        ) {
            escaped.push('^');
        }
        escaped.push(ch);
    }
    escaped
}

pub fn wrap_windows_batch_command(
    script: &Path,
    args: &[String],
    comspec: &str,
) -> Result<CommandSpec> {
    let comspec = comspec.trim();
    let comspec = comspec
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(comspec);
    ensure!(
        !comspec.contains(['"', '\r', '\n', '\0'])
            && path_basename(comspec).eq_ignore_ascii_case("cmd.exe"),
        "ComSpec must name cmd.exe without arguments"
    );
    let script_str = script
        .to_str()
        .with_context(|| format!("Batch script path {} is not UTF-8", script.display()))?;
    validate_batch_token(script_str, "batch script path")?;
    for arg in args {
        validate_batch_token(arg, "argument")?;
    }
    let mut wrapped_args = Vec::with_capacity(args.len() + 6);
    wrapped_args.extend(
        ["/d", "/s", "/c", "if", "1==1"]
            .into_iter()
            .map(str::to_owned),
    );
    wrapped_args.push(escape_batch_arg(script_str));
    for arg in args {
        wrapped_args.push(escape_batch_arg(arg));
    }
    Ok(CommandSpec {
        program: comspec.to_owned(),
        args: wrapped_args,
        extra_env: Vec::new(),
        rw_config_dirs: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "cage-resolve-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        fn touch(&self, rel: &str) -> Result<PathBuf> {
            let mut path = self.0.clone();
            for part in rel.split('/') {
                path.push(part);
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, "")?;
            Ok(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_modern_npm_shims_with_local_node_and_path_fallback() -> Result<()> {
        let dir = TempDir::new()?;
        let path_node = dir.touch("system/node.exe")?;
        for (bin, rel_js) in [
            ("codex.cmd", "node_modules/@openai/codex/bin/codex.js"),
            (
                "claude.cmd",
                "node_modules/@anthropic-ai/claude-code/cli.js",
            ),
            ("gemini.cmd", "node_modules/@google/gemini-cli/dist/cli.js"),
            ("dsh.cmd", "node_modules/deepseek-harness/cli.js"),
            ("opencode.cmd", "node_modules/opencode-ai/bin/opencode.mjs"),
        ] {
            let shim = dir.0.join(bin);
            let script = dir.touch(rel_js)?;
            let win_js = rel_js.replace('/', "\\");
            let content = format!(
                "@ECHO off\r\n\
GOTO start\r\n\
:find_dp0\r\n\
SET dp0=%~dp0\r\n\
EXIT /b\r\n\
:start\r\n\
SETLOCAL\r\n\
CALL :find_dp0\r\n\
\r\n\
IF EXIST \"%dp0%\\node.exe\" (\r\n\
  SET \"_prog=%dp0%\\node.exe\"\r\n\
) ELSE (\r\n\
  SET \"_prog=node\"\r\n\
  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
)\r\n\
\r\n\
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\{win_js}\" %*\r\n"
            );
            let parsed = parse_windows_cmd_shim(&shim, &content, |name| {
                (name == "node.exe" || name == "node").then(|| path_node.clone())
            })
            .context("expected npm shim to parse")?;
            assert_eq!(parsed.0, path_node);
            assert_eq!(parsed.1, vec![script.to_str().unwrap().to_owned()]);
        }

        let local_node = dir.touch("node.exe")?;
        let shim = dir.0.join("codex.cmd");
        let script = dir
            .0
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("bin")
            .join("codex.js");
        let single_line_if = "\
@ECHO off\r\n\
IF EXIST \"%dp0%\\node.exe\" ( SET \"_prog=%dp0%\\node.exe\" ) ELSE ( SET \"_prog=node\" )\r\n\
\"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let parsed = parse_windows_cmd_shim(&shim, single_line_if, |_| None)
            .context("expected local node.exe shim to parse")?;
        assert_eq!(parsed.0, local_node);
        assert_eq!(parsed.1, vec![script.to_str().unwrap().to_owned()]);
        Ok(())
    }

    #[test]
    fn parses_pnpm_yarn_flags_and_direct_exe_shims() -> Result<()> {
        let dir = TempDir::new()?;
        let path_node = dir.touch("bin/node")?;
        let script = dir.touch("node_modules/pkg/cli.cjs")?;
        let shim = dir.0.join("tool.cmd");
        let pnpm = "\
@SETLOCAL\r\n\
@IF EXIST \"%~dp0\\node.exe\" (\r\n\
  \"%~dp0\\node.exe\" --no-warnings \"%~dp0\\node_modules\\pkg\\cli.cjs\" %*\r\n\
) ELSE (\r\n\
  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n\
  node --no-warnings \"%~dp0\\node_modules\\pkg\\cli.cjs\" %*\r\n\
)\r\n";
        let parsed = parse_windows_cmd_shim(&shim, pnpm, |name| {
            (name == "node").then(|| path_node.clone())
        })
        .context("expected pnpm shim to parse")?;
        assert_eq!(parsed.0, path_node);
        assert_eq!(
            parsed.1,
            vec![
                "--no-warnings".to_owned(),
                script.to_str().unwrap().to_owned()
            ]
        );

        let exe = dir.touch("bin/tool.exe")?;
        let direct = "@\"%~dp0\\bin\\tool.exe\" --flag %*\r\n";
        let parsed = parse_windows_cmd_shim(&shim, direct, |_| None)
            .context("expected direct exe shim to parse")?;
        assert_eq!(parsed.0, exe);
        assert_eq!(parsed.1, vec!["--flag".to_owned()]);

        let simple = "@\"%dp0%\\bin\\tool.exe\" %*\r\n";
        let parsed = parse_windows_cmd_shim(&shim, simple, |_| None)
            .context("expected simple exe shim to parse")?;
        assert_eq!(parsed.0, exe);
        assert!(parsed.1.is_empty());
        Ok(())
    }

    #[test]
    fn shim_respects_explicit_node_path_with_spaces() -> Result<()> {
        let repo = crate::git::tests::TempRepo::new()?;
        let dir = repo.0.join("shim folder");
        let bin = dir.join("node bin");
        fs::create_dir_all(&bin)?;
        fs::write(dir.join("node.exe"), "")?;
        let node = bin.join("node.exe");
        fs::write(&node, "")?;
        let shim = dir.join("tool.cmd");
        let body = r#"@"%~dp0node bin\node.exe" "--dir=%~dp0data files" %*"#;
        let (program, args) =
            parse_windows_cmd_shim(&shim, body, |_| None).context("expected explicit node path")?;
        assert_eq!(program, node);
        assert_eq!(
            args,
            [format!("--dir={}", dir.join("data files").display())]
        );
        let multiple = "@node first %*\r\n@node second %*";
        assert!(parse_windows_cmd_shim(&shim, multiple, |_| Some(node.clone())).is_none());
        Ok(())
    }

    #[test]
    fn batch_escaping_matches_pty_quoting_and_normalizes_comspec() -> Result<()> {
        let repo = crate::git::tests::TempRepo::new()?;
        let script = repo.0.join("tool & test.cmd");
        let cmd = r"C:\System Folder\cmd.exe";
        let wrapped = wrap_windows_batch_command(
            &script,
            &["x\u{a0}&y".into(), "x\t&y".into(), "".into()],
            &format!(" \"{cmd}\" "),
        )?;
        assert_eq!(wrapped.program, cmd);
        assert_eq!(wrapped.args[5], script.to_string_lossy());
        assert_eq!(&wrapped.args[6..], ["x\u{a0}^&y", "x\t&y", ""]);
        for invalid in ["cmd.exe /c", "cmd.exe\0", "other.cmd", "\"cmd.exe"] {
            assert!(wrap_windows_batch_command(&script, &[], invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejects_non_shim_scripts_and_unexpanded_vars() -> Result<()> {
        let dir = TempDir::new()?;
        let exe = dir.touch("tool.exe")?;
        let shim = dir.0.join("wrapper.cmd");
        let side_effect = "@echo off\r\necho side-effect\r\n\"%dp0%\\tool.exe\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, side_effect, |_| None).is_none());

        let cmd = dir.touch("cmd.exe")?;
        assert!(
            parse_windows_cmd_shim(&shim, "cmd.exe /c tool %*", |_| Some(cmd.clone())).is_none()
        );
        let env_set = "@echo off\r\nSET \"NODE_PATH=%dp0%\\lib\"\r\n\"%dp0%\\tool.exe\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, env_set, |_| None).is_none());

        let unexpanded = "\"%dp0%\\tool.exe\" %FOO% %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, unexpanded, |_| None).is_none());

        let delayed = "\"%dp0%\\tool.exe\" !BAR! %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, delayed, |_| None).is_none());

        let missing_js = "node \"%dp0%\\missing.js\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, missing_js, |_| Some(exe.clone())).is_none());

        assert!(is_batch_path(Path::new("tool.CMD")));
        assert!(is_batch_path(Path::new("tool.bat")));
        assert!(!is_batch_path(Path::new("tool.exe")));
        Ok(())
    }

    #[test]
    fn wraps_batch_commands_and_defends_against_batbadbut() -> Result<()> {
        let script = Path::new("tool.cmd");
        let wrapped = wrap_windows_batch_command(
            script,
            &[
                "a^b&c|d<e>f(g)h;i,j=k".into(),
                "with space & (parens)".into(),
            ],
            "cmd.exe",
        )?;
        assert_eq!(wrapped.program, "cmd.exe");
        assert_eq!(
            wrapped.args,
            vec![
                "/d",
                "/s",
                "/c",
                "if",
                "1==1",
                "tool.cmd",
                "a^^b^&c^|d^<e^>f^(g^)h^;i^,j^=k",
                "with space & (parens)",
            ]
        );

        for bad in [
            "line1\rline2",
            "line1\nline2",
            "nul\0byte",
            "has\"quote",
            "%COMSPEC%",
            "!DELAYED!",
            "trailing space\\",
        ] {
            assert!(
                wrap_windows_batch_command(script, &[bad.to_owned()], "cmd.exe").is_err(),
                "expected rejection for {bad:?}"
            );
        }
        Ok(())
    }
}
