//! Executable lookup, Windows `.cmd`/`.bat` shim unwrapping, and BatBadBut defense.

use super::CommandSpec;
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

const NPM_TRAMPOLINE_PREFIX: &str = "endlocal & goto #_undefined_# 2>nul || title %comspec% &";

#[cfg(any(windows, test))]
fn is_batch_script(path: &Path) -> bool {
    is_batch_path(path)
}

fn is_batch_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

pub fn resolve_executable(command: &mut CommandSpec, cwd: &Path) -> Result<()> {
    let resolved = which::which_in(&command.program, std::env::var_os("PATH"), cwd)
        .with_context(|| format!("Cannot find executable {}", command.program))?;
    #[cfg(windows)]
    if is_batch_script(&resolved) {
        let content = std::fs::read_to_string(&resolved)
            .with_context(|| format!("Reading batch script {}", resolved.display()))?;
        if let Some((program, mut prefix_args)) =
            parse_windows_cmd_shim(&resolved, &content, |name| {
                which::which_in(name, std::env::var_os("PATH"), cwd).ok()
            })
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
    }
    #[cfg(not(windows))]
    let _ = resolved;
    Ok(())
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle)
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
                search = start + (rest.len() - quoted.len()) + end + 1;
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
    if trimmed.is_empty() || trimmed.starts_with("::") || trimmed.starts_with(':') {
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
    if lower.starts_with("if ") {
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

fn strip_dp0_prefix(token: &str) -> Option<&str> {
    for prefix in ["%~dp0", "%dp0%"] {
        if let Some(rest) = strip_leading_prefix_ci(token, prefix) {
            return Some(rest);
        }
    }
    None
}

fn expand_dp0_token(token: &str, shim_dir: &Path) -> Option<(String, bool)> {
    if let Some(rest) = strip_dp0_prefix(token) {
        let joined = join_shim_relative(shim_dir, rest);
        return Some((joined.to_str()?.to_owned(), true));
    }
    let lower = token.to_ascii_lowercase();
    for needle in ["%~dp0", "%dp0%"] {
        if let Some(idx) = lower.find(needle) {
            let prefix = &token[..idx];
            let rest = &token[idx + needle.len()..];
            let joined = join_shim_relative(shim_dir, rest);
            return Some((format!("{prefix}{}", joined.to_str()?), false));
        }
    }
    Some((token.to_owned(), false))
}

fn has_unexpanded_var(text: &str) -> bool {
    text.contains('%') || text.contains('!')
}

fn path_basename(raw: &str) -> &str {
    raw.rsplit(['\\', '/']).next().unwrap_or(raw)
}

fn is_node_name(raw: &str) -> bool {
    let name = path_basename(raw);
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
    let expanded_targets = if raw_program.eq_ignore_ascii_case("%_prog%") {
        if prog_candidates.is_empty() {
            return None;
        }
        prog_candidates.to_vec()
    } else {
        vec![raw_program.to_owned()]
    };
    for target in expanded_targets {
        let (expanded, from_dp0) = expand_dp0_token(&target, shim_dir)?;
        if has_unexpanded_var(&expanded) {
            continue;
        }
        let resolved = if is_node_name(&expanded) {
            let local = shim_dir.join("node.exe");
            if local.is_file() {
                Some(local)
            } else {
                find_in_path("node.exe").or_else(|| find_in_path("node"))
            }
        } else if from_dp0 || expanded.contains(['\\', '/']) {
            let path = PathBuf::from(&expanded);
            path.is_file().then_some(path)
        } else {
            find_in_path(&expanded)
        };
        if let Some(path) = resolved {
            if path.is_file() && !is_batch_path(&path) {
                return Some(path);
            }
        }
    }
    None
}

pub fn parse_windows_cmd_shim(
    shim_path: &Path,
    content: &str,
    mut find_in_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<(PathBuf, Vec<String>)> {
    let shim_dir = shim_path.parent()?;
    let mut prog_candidates = Vec::new();
    let mut invocations = Vec::new();
    for line in content.lines() {
        match classify_line(line, &mut prog_candidates) {
            LineKind::Boilerplate => {}
            LineKind::Invocation(invocation) => invocations.push(invocation),
            LineKind::Unknown => return None,
        }
    }
    for invocation in invocations {
        if contains_ci(invocation, "%*") {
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
            let Some((expanded, _)) = expand_dp0_token(token, shim_dir) else {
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
        !(value.chars().any(char::is_whitespace) && value.ends_with('\\')),
        "Cannot safely pass {label} containing whitespace and a trailing backslash to a Windows batch script (BatBadBut defense); use a .exe binary or direct node entrypoint instead"
    );
    Ok(())
}

fn escape_batch_arg(raw: &str) -> String {
    if raw.chars().any(char::is_whitespace) {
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
        let script = dir.0.join("node_modules/@openai/codex/bin/codex.js");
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
    fn rejects_non_shim_scripts_and_unexpanded_vars() -> Result<()> {
        let dir = TempDir::new()?;
        let exe = dir.touch("tool.exe")?;
        let shim = dir.0.join("wrapper.cmd");
        let side_effect = "@echo off\r\necho side-effect\r\n\"%dp0%\\tool.exe\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, side_effect, |_| None).is_none());

        let env_set = "@echo off\r\nSET \"NODE_PATH=%dp0%\\lib\"\r\n\"%dp0%\\tool.exe\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, env_set, |_| None).is_none());

        let unexpanded = "\"%dp0%\\tool.exe\" %FOO% %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, unexpanded, |_| None).is_none());

        let delayed = "\"%dp0%\\tool.exe\" !BAR! %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, delayed, |_| None).is_none());

        let missing_js = "node \"%dp0%\\missing.js\" %*\r\n";
        assert!(parse_windows_cmd_shim(&shim, missing_js, |_| Some(exe.clone())).is_none());

        assert!(is_batch_script(Path::new("tool.CMD")));
        assert!(is_batch_script(Path::new("tool.bat")));
        assert!(!is_batch_script(Path::new("tool.exe")));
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
