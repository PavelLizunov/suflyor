//! In-app installer for the suflyor Hermes plugin (ТЗ 2026-07-10: установка
//! ТОЛЬКО из приложения — без zip/скриптов, как TTS/OCR-движки).
//!
//! The plugin sources are embedded at compile time; the Settings button calls
//! [`install_plugin`], which:
//! 1. writes `plugin.yaml` + `__init__.py` into `<hermes home>/plugins/suflyor/`
//!    (overwrite = upgrade; idempotent);
//! 2. line-merges `SUFLYOR_BRIDGE_URL` / `SUFLYOR_BRIDGE_TOKEN` into
//!    `<hermes home>/.env` (everything else preserved byte-for-byte);
//! 3. adds `suflyor` to `plugins.enabled` in `<hermes home>/config.yaml` via a
//!    conservative TEXT edit — never a YAML re-dump (the user's config is a
//!    73KB commented file; `hermes plugins enable` would strip every comment).
//!    Unrecognized shapes are left untouched with a manual hint instead.
//!
//! Hermes home resolution mirrors hermes-agent's `get_hermes_home()`:
//! `HERMES_HOME` env override, else the platform-native default —
//! `%LOCALAPPDATA%\hermes` on Windows, `~/.hermes` elsewhere.

use std::path::{Path, PathBuf};

const PLUGIN_YAML: &str = include_str!("../../integrations/hermes-plugin/suflyor/plugin.yaml");
const PLUGIN_INIT: &str = include_str!("../../integrations/hermes-plugin/suflyor/__init__.py");

/// Resolve the Hermes home directory (`HERMES_HOME` env override, else the
/// platform default). Returns `None` only when no base directory can be
/// derived at all (no LOCALAPPDATA/USERPROFILE/HOME).
pub fn hermes_home() -> Option<PathBuf> {
    if let Ok(h) = std::env::var("HERMES_HOME") {
        let t = h.trim();
        if !t.is_empty() {
            return Some(PathBuf::from(t));
        }
    }
    if cfg!(windows) {
        let base = std::env::var("LOCALAPPDATA")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("USERPROFILE")
                    .ok()
                    .map(|s| PathBuf::from(s).join("AppData").join("Local"))
            })?;
        Some(base.join("hermes"))
    } else {
        std::env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join(".hermes"))
    }
}

/// The bridge URL the LOCAL Hermes should call. A loopback or wildcard bind
/// is reachable via 127.0.0.1; a specific non-loopback bind (e.g. a Tailscale
/// IP) is only reachable via that address.
pub fn bridge_url_for_env(bind_host: &str, port: u16) -> String {
    let h = bind_host.trim();
    let host = if h.is_empty() || h == "0.0.0.0" || crate::bridge::is_loopback_host(h) {
        "127.0.0.1"
    } else {
        h
    };
    format!("http://{host}:{port}")
}

/// Bring the Hermes `.env`, which holds the bridge token, from `old` to `new`: owner-only
/// on Unix. An unchanged file is not rewritten, only restricted.
fn sync_env(path: &Path, old: &str, new: &str) -> std::io::Result<()> {
    if new != old {
        return crate::paths::write_private(path, new.as_bytes());
    }
    if path.exists() {
        crate::paths::restrict_to_owner(path)?;
    }
    Ok(())
}

/// Why a Hermes file step stopped. The Settings tab words it in the UI language.
#[derive(Debug)]
pub enum HermesError {
    /// No Hermes on this machine: the home directory that was looked for, if one is known.
    NotFound(Option<PathBuf>),
    /// Reading or writing this Hermes file or directory failed.
    Io(PathBuf, std::io::Error),
    /// `config.yaml` has a shape the line edit does not touch.
    UnsupportedConfig,
}

/// What [`install_plugin`] left in Hermes.
#[derive(Debug, PartialEq, Eq)]
pub enum PluginInstalled {
    /// Files written and `suflyor` added to `plugins.enabled`.
    Enabled,
    /// Files rewritten; the plugin was already enabled.
    Updated,
    /// Files written, but `config.yaml` must be enabled by hand.
    FilesOnly,
}

/// The existing Hermes home, or why there is none.
fn existing_home() -> Result<PathBuf, HermesError> {
    let home = hermes_home().ok_or(HermesError::NotFound(None))?;
    if home.is_dir() {
        Ok(home)
    } else {
        Err(HermesError::NotFound(Some(home)))
    }
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> HermesError + '_ {
    move |e| HermesError::Io(path.to_path_buf(), e)
}

/// Install the plugin into the local Hermes: files + `.env` + `config.yaml`.
pub fn install_plugin(bridge_url: &str, token: &str) -> Result<PluginInstalled, HermesError> {
    install_plugin_at(&existing_home()?, bridge_url, token)
}

fn install_plugin_at(
    home: &Path,
    bridge_url: &str,
    token: &str,
) -> Result<PluginInstalled, HermesError> {
    // 1. Plugin files (overwrite = upgrade path).
    let pdir = home.join("plugins").join("suflyor");
    std::fs::create_dir_all(&pdir).map_err(io_at(&pdir))?;
    let yaml_path = pdir.join("plugin.yaml");
    std::fs::write(&yaml_path, PLUGIN_YAML).map_err(io_at(&yaml_path))?;
    let init_path = pdir.join("__init__.py");
    std::fs::write(&init_path, PLUGIN_INIT).map_err(io_at(&init_path))?;

    // 2. .env merge (create if absent). Default to empty ONLY when the file
    // does not exist — any other read error (permissions, non-UTF-8) must
    // abort, or the merge would silently REPLACE the user's secrets file.
    let env_path = home.join(".env");
    let env_old = match std::fs::read_to_string(&env_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(HermesError::Io(env_path, e)),
    };
    let env_new = merge_env_text(&env_old, bridge_url, token);
    sync_env(&env_path, &env_old, &env_new).map_err(io_at(&env_path))?;

    // 3. config.yaml enable.
    let cfg_path = home.join("config.yaml");
    let config = ConfigFile::read(&cfg_path).map_err(io_at(&cfg_path))?;
    match enable_in_config_text(&config.text) {
        EnableEdit::Updated(new_text) => {
            config
                .update(&cfg_path, new_text.as_bytes())
                .map_err(io_at(&cfg_path))?;
            Ok(PluginInstalled::Enabled)
        }
        EnableEdit::AlreadyEnabled => {
            config.restrict(&cfg_path).map_err(io_at(&cfg_path))?;
            Ok(PluginInstalled::Updated)
        }
        EnableEdit::Unsupported => Ok(PluginInstalled::FilesOnly),
    }
}

/// Ensure the local Hermes API server is enabled with a key, creating both
/// when missing (the «Ключ из локального Hermes» button — the tester should
/// never have to hand-edit YAML to learn what an API_SERVER_KEY is).
/// Returns `(key, changed)`; `changed` says config.yaml was rewritten (⇒ the
/// user must restart Hermes).
pub fn ensure_api_server() -> Result<(String, bool), HermesError> {
    ensure_api_server_at(
        &existing_home()?.join("config.yaml"),
        crate::bridge::generate_token,
    )
}

struct ConfigFile {
    text: String,
    #[cfg(unix)]
    source: Option<(std::fs::File, std::fs::Metadata)>,
}

impl ConfigFile {
    #[cfg(unix)]
    fn read(path: &Path) -> std::io::Result<Self> {
        use std::io::{self, Read};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        // The user can point HERMES_HOME at an existing directory via a link.
        // The resolved layout must remain stable during the edit.
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = std::fs::metadata(parent)?;
        // SAFETY: geteuid has no arguments.
        let uid = unsafe { libc::geteuid() };
        if !parent.is_dir() || parent.uid() != uid || parent.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "Hermes config requires a user-controlled directory",
            ));
        }
        let entry = match std::fs::symlink_metadata(path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    text: String::new(),
                    source: None,
                });
            }
            Err(error) => return Err(error),
        };
        // Reject special files before open. NOFOLLOW protects the final name,
        // and NONBLOCK protects against a concurrent substitution with a FIFO.
        validate_config_inode(&entry, uid)?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        validate_config_inode(&metadata, uid)?;
        check_config_unchanged(&entry, &metadata)?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        check_config_unchanged(&metadata, &file.metadata()?)?;
        Ok(Self {
            text,
            source: Some((file, metadata)),
        })
    }

    #[cfg(not(unix))]
    fn read(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self { text }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                text: String::new(),
            }),
            Err(error) => Err(error),
        }
    }

    #[cfg(unix)]
    fn restrict(&self, path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        if let Some((file, original)) = &self.source {
            check_config_unchanged(original, &std::fs::symlink_metadata(path)?)?;
            if original.mode() & 0o7777 != 0o600 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn restrict(&self, path: &Path) -> std::io::Result<()> {
        crate::paths::restrict_to_owner(path)
    }

    #[cfg(unix)]
    fn update(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        if let Some((_, original)) = &self.source {
            check_config_unchanged(original, &std::fs::symlink_metadata(path)?)?;
            // Replace the directory entry atomically; the opened inode is
            // never truncated. This check is not a filesystem compare-and-swap.
            temp.persist(path).map_err(|error| error.error)?;
        } else {
            temp.persist_noclobber(path).map_err(|error| error.error)?;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn update(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        crate::paths::write_private(path, bytes)
    }
}

#[cfg(unix)]
fn validate_config_inode(metadata: &std::fs::Metadata, uid: libc::uid_t) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    if metadata.is_file() && metadata.uid() == uid && metadata.nlink() == 1 {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "Hermes config must be a singly linked, user-owned regular file",
        ))
    }
}

#[cfg(unix)]
fn check_config_unchanged(
    original: &std::fs::Metadata,
    current: &std::fs::Metadata,
) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    validate_config_inode(current, original.uid())?;
    if original.dev() != current.dev()
        || original.ino() != current.ino()
        || original.size() != current.size()
        || original.mtime() != current.mtime()
        || original.mtime_nsec() != current.mtime_nsec()
        || original.ctime() != current.ctime()
        || original.ctime_nsec() != current.ctime_nsec()
    {
        return Err(std::io::Error::other("Hermes config changed during edit"));
    }
    Ok(())
}

fn ensure_api_server_at(
    cfg_path: &Path,
    generate_key: impl Fn() -> String,
) -> Result<(String, bool), HermesError> {
    let config = ConfigFile::read(cfg_path).map_err(io_at(cfg_path))?;
    match ensure_api_server_text(&config.text, generate_key) {
        ApiEdit::Ready(key) => {
            config.restrict(cfg_path).map_err(io_at(cfg_path))?;
            Ok((key, false))
        }
        ApiEdit::Updated(text, key) => {
            config
                .update(cfg_path, text.as_bytes())
                .map_err(io_at(cfg_path))?;
            Ok((key, true))
        }
        ApiEdit::Unsupported => Err(HermesError::UnsupportedConfig),
    }
}

/// Result of the api_server config edit.
#[derive(Debug, PartialEq, Eq)]
pub enum ApiEdit {
    /// Server already enabled with this key — nothing written.
    Ready(String),
    /// New file content + the key now in effect.
    Updated(String, String),
    /// Shapes we refuse to touch (flow mappings, odd scalars).
    Unsupported,
}

/// Enable `platforms.api_server` + ensure `extra.key` via a conservative
/// line edit (same philosophy as [`enable_in_config_text`]): only bare
/// block-style keys are edited; anything exotic → [`ApiEdit::Unsupported`].
pub fn ensure_api_server_text(existing: &str, gen_key: impl Fn() -> String) -> ApiEdit {
    let eol = eol_of(existing);
    let normalized = existing.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let bare_key_at = |l: &str, name: &str| -> bool {
        let no_comment = l.split('#').next().unwrap_or("");
        no_comment.trim_end().trim_start() == format!("{name}:")
    };
    // Top-level `platforms:` (column 0, no inline value, not a comment).
    let platforms_idx = lines
        .iter()
        .position(|l| indent_of(l) == 0 && bare_key_at(l, "platforms"));
    // A top-level `platforms: {...}` flow form → refuse.
    if platforms_idx.is_none()
        && lines.iter().any(|l| {
            indent_of(l) == 0
                && l.trim_start().starts_with("platforms:")
                && !l
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches("platforms:")
                    .trim()
                    .is_empty()
        })
    {
        return ApiEdit::Unsupported;
    }

    let Some(pidx) = platforms_idx else {
        // No platforms block — append a fresh one (the stock hermes config).
        let key = gen_key();
        let mut out = normalized.trim_end_matches('\n').to_string();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "platforms:\n  api_server:\n    enabled: true\n    extra:\n      key: \"{key}\"\n"
        ));
        return finish_api(out, eol, key);
    };

    // The platforms block: up to the next top-level key.
    let mut block_end = lines.len();
    for (i, l) in lines.iter().enumerate().skip(pidx + 1) {
        if !l.trim().is_empty() && indent_of(l) == 0 {
            block_end = i;
            break;
        }
    }
    let api_idx = lines
        .iter()
        .enumerate()
        .take(block_end)
        .skip(pidx + 1)
        .find(|(_, l)| bare_key_at(l, "api_server"))
        .map(|(i, _)| i);

    let mut out_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

    let Some(aidx) = api_idx else {
        // platforms: exists, api_server doesn't — insert the whole sub-block.
        if lines
            .iter()
            .take(block_end)
            .skip(pidx + 1)
            .any(|l| l.trim_start().starts_with("api_server:"))
        {
            return ApiEdit::Unsupported; // flow / inline form
        }
        let key = gen_key();
        let pad = " ".repeat(indent_of(lines[pidx]) + 2);
        out_lines.insert(pidx + 1, format!("{pad}api_server:"));
        out_lines.insert(pidx + 2, format!("{pad}  enabled: true"));
        out_lines.insert(pidx + 3, format!("{pad}  extra:"));
        out_lines.insert(pidx + 4, format!("{pad}    key: \"{key}\""));
        return finish_api(out_lines.join("\n"), eol, key);
    };

    // api_server block bounds: deeper-indented lines only.
    let a_indent = indent_of(lines[aidx]);
    let mut a_end = block_end;
    for (i, l) in lines.iter().enumerate().take(block_end).skip(aidx + 1) {
        if !l.trim().is_empty() && indent_of(l) <= a_indent {
            a_end = i;
            break;
        }
    }

    // Locate enabled: / extra: inside it (original indices).
    let mut enabled_idx: Option<usize> = None;
    let mut extra_idx: Option<usize> = None;
    for (i, l) in lines.iter().enumerate().take(a_end).skip(aidx + 1) {
        let t = l.split('#').next().unwrap_or("").trim();
        if t.starts_with("enabled:") && enabled_idx.is_none() {
            enabled_idx = Some(i);
        }
        if t.starts_with("extra:") && extra_idx.is_none() {
            extra_idx = Some(i);
        }
    }

    // Plan edits on ORIGINAL indices; apply bottom-up so nothing shifts.
    let mut replaces: Vec<(usize, String)> = Vec::new();
    let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();

    match enabled_idx {
        Some(ei) => {
            let val = lines[ei]
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("enabled:")
                .trim()
                .to_string();
            match val.as_str() {
                "true" => {}
                "false" => {
                    let pad = " ".repeat(indent_of(lines[ei]));
                    replaces.push((ei, format!("{pad}enabled: true")));
                }
                _ => return ApiEdit::Unsupported,
            }
        }
        None => {
            let pad = " ".repeat(a_indent + 2);
            inserts.push((aidx, vec![format!("{pad}enabled: true")]));
        }
    }

    let key = match extra_idx {
        Some(xi) => {
            let after = lines[xi]
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("extra:")
                .trim()
                .to_string();
            if !after.is_empty() {
                return ApiEdit::Unsupported; // extra: {...}
            }
            let x_indent = indent_of(lines[xi]);
            let mut x_end = a_end;
            for (i, l) in lines.iter().enumerate().take(a_end).skip(xi + 1) {
                if !l.trim().is_empty() && indent_of(l) <= x_indent {
                    x_end = i;
                    break;
                }
            }
            let key_idx = lines
                .iter()
                .enumerate()
                .take(x_end)
                .skip(xi + 1)
                .find(|(_, l)| l.split('#').next().unwrap_or("").trim().starts_with("key:"))
                .map(|(i, _)| i);
            match key_idx {
                Some(ki) => {
                    let val = lines[ki]
                        .split('#')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_start_matches("key:")
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .to_string();
                    if val.is_empty() {
                        let key = gen_key();
                        let pad = " ".repeat(indent_of(lines[ki]));
                        replaces.push((ki, format!("{pad}key: \"{key}\"")));
                        key
                    } else {
                        val
                    }
                }
                None => {
                    let key = gen_key();
                    let pad = " ".repeat(x_indent + 2);
                    inserts.push((xi, vec![format!("{pad}key: \"{key}\"")]));
                    key
                }
            }
        }
        None => {
            let key = gen_key();
            let pad = " ".repeat(a_indent + 2);
            inserts.push((
                aidx,
                vec![format!("{pad}extra:"), format!("{pad}  key: \"{key}\"")],
            ));
            key
        }
    };

    if replaces.is_empty() && inserts.is_empty() {
        return ApiEdit::Ready(key);
    }
    for (i, text) in replaces {
        out_lines[i] = text;
    }
    // Bottom-up so earlier insertion points stay valid.
    inserts.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
    for (i, rows) in inserts {
        for (n, row) in rows.into_iter().enumerate() {
            out_lines.insert(i + 1 + n, row);
        }
    }
    finish_api(out_lines.join("\n"), eol, key)
}

/// Re-apply EOL style and wrap as `Updated(text, key)`.
fn finish_api(text: String, eol: &str, key: String) -> ApiEdit {
    let mut t = text;
    if !t.ends_with('\n') {
        t.push('\n');
    }
    if eol == "\r\n" {
        t = t.replace('\n', "\r\n");
    }
    ApiEdit::Updated(t, key)
}

/// Result of the conservative `config.yaml` text edit.
#[derive(Debug, PartialEq, Eq)]
pub enum EnableEdit {
    /// New file content to write (plugin appended to `plugins.enabled`).
    Updated(String),
    /// `suflyor` is already in the enabled list — nothing to write.
    AlreadyEnabled,
    /// The `plugins:` block has a shape we refuse to touch (flow mapping,
    /// non-list `enabled:` …) — the caller shows a manual hint instead.
    Unsupported,
}

/// Detect the file's dominant line ending so the edit doesn't churn it.
fn eol_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// Merge `SUFLYOR_BRIDGE_URL` / `SUFLYOR_BRIDGE_TOKEN` into dotenv text:
/// replace existing assignments in place, append missing ones at the end.
/// Every other line is preserved verbatim. Idempotent.
pub fn merge_env_text(existing: &str, url: &str, token: &str) -> String {
    let eol = eol_of(existing);
    let normalized = existing.replace("\r\n", "\n");
    let url_line = format!("SUFLYOR_BRIDGE_URL={url}");
    let token_line = format!("SUFLYOR_BRIDGE_TOKEN={token}");
    let mut saw_url = false;
    let mut saw_token = false;
    let mut out: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        let t = line.trim_start();
        if t.starts_with("SUFLYOR_BRIDGE_URL=") {
            out.push(url_line.clone());
            saw_url = true;
        } else if t.starts_with("SUFLYOR_BRIDGE_TOKEN=") {
            out.push(token_line.clone());
            saw_token = true;
        } else {
            out.push(line.to_string());
        }
    }
    // Drop a single trailing empty segment (split artifact of a trailing \n)
    // so appends don't create blank-line drift; re-added by join+push below.
    if out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    if !saw_url || !saw_token {
        out.push(String::new());
        out.push("# suflyor bridge (added by the suflyor app)".to_string());
        if !saw_url {
            out.push(url_line);
        }
        if !saw_token {
            out.push(token_line);
        }
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    if eol == "\r\n" {
        joined = joined.replace('\n', "\r\n");
    }
    joined
}

/// Indent width (spaces) of a line. Tabs are treated as unsupported YAML
/// indentation by the callers (they only compare equality/ordering, and a
/// tab-indented hermes config never ships), so counting spaces suffices.
fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Add `- suflyor` to `plugins.enabled` via a conservative line edit.
/// Handles: no file / no `plugins:` key (append block), block-style
/// `enabled:` lists (insert item), `enabled: []` (convert to block),
/// already-listed (no-op). Anything else → [`EnableEdit::Unsupported`].
pub fn enable_in_config_text(existing: &str) -> EnableEdit {
    let eol = eol_of(existing);
    let normalized = existing.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    // Locate a TOP-LEVEL `plugins:` key (column 0; ignore comments).
    let plugins_idx = lines.iter().position(|l| {
        let no_comment = l.split('#').next().unwrap_or("");
        indent_of(l) == 0 && no_comment.trim_end() == "plugins:"
    });

    // Top-level `plugins:` with inline content (flow mapping) → refuse.
    let has_flow_plugins = lines.iter().any(|l| {
        indent_of(l) == 0
            && l.trim_start().starts_with("plugins:")
            && !l
                .split('#')
                .next()
                .unwrap_or("")
                .trim_end()
                .trim_start_matches("plugins:")
                .trim()
                .is_empty()
    });
    if plugins_idx.is_none() && has_flow_plugins {
        return EnableEdit::Unsupported;
    }

    let Some(pidx) = plugins_idx else {
        // No plugins block at all — append one (the common fresh-install case).
        let mut out = normalized.trim_end_matches('\n').to_string();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("plugins:\n  enabled:\n    - suflyor\n");
        return finish(out, eol);
    };

    // Scan the plugins block: lines after `plugins:` until the next
    // top-level key (indent 0 with content).
    let mut block_end = lines.len();
    for (i, l) in lines.iter().enumerate().skip(pidx + 1) {
        if !l.trim().is_empty() && indent_of(l) == 0 {
            block_end = i;
            break;
        }
    }

    // Find `enabled:` inside the block — the SHALLOWEST match, so a nested
    // `plugins.entries.<x>.enabled:` never shadows the real allow-list.
    let mut enabled_idx: Option<usize> = None;
    for (i, l) in lines.iter().enumerate().take(block_end).skip(pidx + 1) {
        let no_comment = l.split('#').next().unwrap_or("");
        if no_comment.trim().starts_with("enabled:") {
            let shallower = match enabled_idx {
                Some(prev) => indent_of(l) < indent_of(lines[prev]),
                None => true,
            };
            if shallower {
                enabled_idx = Some(i);
            }
        }
    }

    let mut out_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

    match enabled_idx {
        None => {
            // `plugins:` exists but no `enabled:` — insert both lines right
            // after the `plugins:` line.
            out_lines.insert(pidx + 1, "  enabled:".to_string());
            out_lines.insert(pidx + 2, "    - suflyor".to_string());
        }
        Some(eidx) => {
            let eline = &lines[eidx];
            let e_indent = indent_of(eline);
            let after_colon = eline
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("enabled:")
                .trim()
                .to_string();
            if after_colon == "[]" {
                // Empty flow list → convert to a block list with our item.
                let pad = " ".repeat(e_indent);
                out_lines[eidx] = format!("{pad}enabled:");
                out_lines.insert(eidx + 1, format!("{pad}  - suflyor"));
                return finish(out_lines.join("\n"), eol);
            }
            if !after_colon.is_empty() {
                // Non-empty flow list / scalar — refuse to guess.
                return EnableEdit::Unsupported;
            }
            // Block list: walk items (deeper-indented `- …` lines).
            let mut item_indent: Option<usize> = None;
            let mut last_item = eidx;
            for (i, l) in lines.iter().enumerate().take(block_end).skip(eidx + 1) {
                if l.trim().is_empty() {
                    continue;
                }
                let ind = indent_of(l);
                if ind <= e_indent {
                    break;
                }
                let t = l.trim_start();
                if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("-")) {
                    let name = item.trim().trim_matches('"').trim_matches('\'');
                    if name == "suflyor" {
                        return EnableEdit::AlreadyEnabled;
                    }
                    item_indent.get_or_insert(ind);
                    last_item = i;
                }
            }
            let pad = " ".repeat(item_indent.unwrap_or(e_indent + 2));
            out_lines.insert(last_item + 1, format!("{pad}- suflyor"));
        }
    }
    finish(out_lines.join("\n"), eol)
}

/// Re-apply the original EOL style and wrap as `Updated`.
fn finish(text: String, eol: &str) -> EnableEdit {
    let mut t = text;
    if !t.ends_with('\n') {
        t.push('\n');
    }
    if eol == "\r\n" {
        t = t.replace('\n', "\r\n");
    }
    EnableEdit::Updated(t)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn config_fixture_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        home
    }

    #[cfg(unix)]
    #[test]
    fn config_yaml_update_preserves_a_file_changed_since_read() {
        let home = config_fixture_home();
        let path = home.path().join("config.yaml");
        let missing = ConfigFile::read(&path).unwrap();
        std::fs::write(&path, "original: true\n").unwrap();
        assert!(missing.update(&path, b"plugins: {}\n").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original: true\n");

        let read = ConfigFile::read(&path).unwrap();
        let replacement = "replacement: true\n";
        std::fs::write(&path, replacement).unwrap();
        assert!(read.update(&path, b"plugins: {}\n").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 1);
    }

    #[test]
    fn hermes_config_read_error_preserves_existing_bytes() {
        let home = config_fixture_home();
        let path = home.path().join("config.yaml");
        let invalid = [0xff, 0xfe, 0xf0];
        std::fs::write(&path, invalid).unwrap();

        let install = install_plugin_at(home.path(), "http://127.0.0.1:8654", "fixture-token");
        assert!(matches!(install, Err(HermesError::Io(p, _)) if p == path));
        let server = ensure_api_server_at(&path, || "fixture-api-key".to_string());
        assert!(matches!(server, Err(HermesError::Io(p, _)) if p == path));
        assert_eq!(std::fs::read(&path).unwrap(), invalid);
    }
}
