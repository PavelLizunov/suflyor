//! Guard: every production `Command::new` in overlay-backend must apply
//! `CREATE_NO_WINDOW` (via the shared `download::no_window` helper, the
//! `hidden_command` wrapper, or an inline `creation_flags` call) so
//! GUI-launched workers never flash a console window on Windows.
//!
//! Mirrors the source-scan approach of `slint-experiment/tests/icon_guard.rs`.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use proc_macro2::{TokenStream, TokenTree};
use std::fs;
use std::path::Path;

fn collect_rs_files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            collect_rs_files_under(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs")
            && !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|name| name == "tests.rs" || name.starts_with("tests_"))
        {
            out.push(path);
        }
    }
}

fn erase(bytes: &mut [u8]) {
    for byte in bytes {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// Keep offsets and line numbers while removing Rust comments and quoted text.
/// In particular a description of creation_flags must never count as a call.
fn code_only(src: &str) -> String {
    let mut bytes = src.as_bytes().to_vec();
    erase(&mut bytes);
    let mut streams = vec![src.parse::<TokenStream>().expect("parse Rust source")];
    while let Some(tokens) = streams.pop() {
        for token in tokens {
            let span = token.span().byte_range();
            let raw = &src.as_bytes()[span.clone()];
            // Doc comments become synthetic attributes sharing the comment's span.
            if raw.starts_with(b"//") || raw.starts_with(b"/*") {
                continue;
            }
            match token {
                TokenTree::Literal(_) => {}
                TokenTree::Group(group) => {
                    bytes[span.start] = raw[0];
                    bytes[span.end - 1] = raw[raw.len() - 1];
                    streams.push(group.stream());
                }
                _ => bytes[span].copy_from_slice(raw),
            }
        }
    }
    // A test/helper/OS-specific block can be followed by more production code.
    // Skip its own item only, retaining every following function.
    for (start, _) in src.match_indices("#[") {
        if bytes[start] != b'#' {
            continue;
        }
        let Some(offset) = src[start..].find(']') else {
            continue;
        };
        let end = start + offset + 1;
        if !matches!(
            compact(&src[start..end]).as_str(),
            "#[cfg(test)]"
                | "#[test]"
                | "#[tokio::test]"
                | "#[cfg(unix)]"
                | "#[cfg(not(windows))]"
                | "#[cfg(target_os=\"macos\")]"
                | "#[cfg(target_os=\"linux\")]"
        ) {
            continue;
        }
        let end = item_end(&bytes, end);
        erase(&mut bytes[start..end]);
    }
    String::from_utf8(bytes).unwrap()
}

fn item_end(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    for (offset, &byte) in bytes[start..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' if depth > 1 => depth -= 1,
            b'}' => return start + offset + 1,
            b';' if depth == 0 => return start + offset + 1,
            _ => {}
        }
    }
    bytes.len()
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}

fn failures(file: &str, src: &str) -> Vec<usize> {
    let code = code_only(src);
    let mut missing = vec![];
    for (at, _) in code.match_indices("Command::new") {
        let start = code[..at].rfind("fn ").unwrap_or(0);
        let end = item_end(code.as_bytes(), start).max(at);
        let before = &code[start..at];
        let after = compact(&code[at..end]);
        let header = before.split_once('(').map_or(before, |(name, _)| name);
        let prefix = compact(before);
        if (file == "src/update.rs"
            && header == "fn run_installer"
            && after.starts_with("Command::new(path).spawn("))
            || prefix.ends_with("no_window(")
            || prefix.ends_with("no_window(&mut")
        {
            continue;
        }
        // The catalogue builder returns an unstarted command to one of
        // the checked launchers below. It may never launch it directly.
        let stop = [".spawn(", ".output(", ".status("]
            .iter()
            .filter_map(|marker| after.find(marker))
            .min()
            .unwrap_or(after.len());
        if file == "src/local_ai/strata_catalogue.rs"
            && header == "fn catalogue_command"
            && stop == after.len()
        {
            continue;
        }
        let before_launch = &after[..stop];
        let variable = before
            .rsplit_once('=')
            .and_then(|(lhs, _)| lhs.split_whitespace().last());
        let guarded = variable.is_some_and(|var| {
            before_launch.contains(&format!("no_window(&mut{var})"))
                || before_launch.contains(&format!("{var}.creation_flags(CREATE_NO_WINDOW)"))
                || before_launch.contains(&format!("spawn_owned(&mut{var})"))
                || before_launch.contains(&format!("spawn_server(&mut{var},"))
                || before_launch.contains(&format!("command_json(&mut{var},"))
                || before_launch.contains(&format!("command_json_with_timeout(&mut{var},"))
        });
        // Strata returns the platform-specific command from a cfg block,
        // then passes that result to the checked setup wrapper.
        let setup =
            file == "src/local_ai/strata.rs" && before_launch.contains("run_setup_command(");
        if !guarded && !setup {
            missing.push(code[..at].bytes().filter(|&b| b == b'\n').count() + 1);
        }
    }
    missing
}

#[test]
fn every_command_spawn_hides_its_console() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = vec![];
    collect_rs_files_under(&root.join("src"), &mut paths);
    paths.sort();
    let mut issues = Vec::new();
    for path in paths {
        let file = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if file == "src/update/macos.rs" {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        if !src.contains("Command::new") {
            continue;
        }
        for line in failures(&file, &src) {
            issues.push(format!(
                "{file}:{line}: Command::new without CREATE_NO_WINDOW"
            ));
        }
    }
    assert!(
        issues.is_empty(),
        "console-window guard failed:\n{}",
        issues.join("\n")
    );
}

#[test]
fn launch_wrappers_keep_their_windowless_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (file, name, call) in [
        (
            "download.rs",
            "no_window",
            "cmd.creation_flags(CREATE_NO_WINDOW)",
        ),
        ("local_ai.rs", "spawn_owned", "no_window(cmd)"),
        ("local_ai/port_auth.rs", "spawn_server", "spawn_owned(cmd)"),
        (
            "local_ai/strata.rs",
            "run_setup_command",
            "spawn_owned(cmd)",
        ),
        (
            "local_ai/strata_catalogue.rs",
            "command_json",
            "command_json_with_timeout(command,",
        ),
        (
            "local_ai/strata_catalogue.rs",
            "command_json_with_timeout",
            "spawn_owned(command)",
        ),
    ] {
        let code = code_only(&fs::read_to_string(root.join(file)).unwrap());
        let start = code
            .find(&format!("fn {name}("))
            .or_else(|| code.find(&format!("fn {name}<")))
            .unwrap();
        let body = compact(&code[start..item_end(code.as_bytes(), start)]);
        assert!(body.contains(call), "{file}: {name} must call {call}");
    }
}

#[test]
fn comments_strings_and_other_commands_cannot_hide_a_missing_flag() {
    let source = r##"#[cfg(test)]
mod tests { fn mock() { Command::new("ignored"); } }
fn live() {
    let mut cmd = Command::new("first");
    /// cmd.creation_flags(CREATE_NO_WINDOW);
    // no_window(&mut cmd);
    /* nested /* no_window(&mut cmd) */ */
    let _comment = r#"no_window(&mut cmd)"#;
    no_window(&mut another);
    cmd.spawn();
    no_window(&mut cmd);
}
fn hidden() {
    let mut cmd = Command::new("second");
    no_window(&mut cmd).spawn();
}"##;
    assert_eq!(failures("fixture.rs", source), [4]);
}

#[test]
fn removing_real_window_flags_breaks_the_guard() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for module in [
        "codex_subscription",
        "tts",
        "diarize",
        "nemotron_diar",
        "local_ai",
    ] {
        let file = format!("src/{module}.rs");
        let src = fs::read_to_string(root.join(&file)).unwrap();
        let altered = src.replace("crate::download::no_window(", "/* no_window */ unguarded(");
        assert!(
            !failures(&file, &altered).is_empty(),
            "missing protection went unnoticed in {file}"
        );
    }
}
