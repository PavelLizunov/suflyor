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

/// Use a local address of the matching family for wildcard binds.
/// Literal IPv6 addresses require brackets in URLs.
pub fn bridge_url_for_env(bind_host: &str, port: u16) -> String {
    let host = bind_host.trim();
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::Ipv6Addr>() {
        let ip = if ip.is_unspecified() {
            std::net::Ipv6Addr::LOCALHOST
        } else {
            ip
        };
        return format!("http://[{ip}]:{port}");
    }
    let host = match host {
        "" | "0.0.0.0" | "localhost" => "127.0.0.1",
        host => host,
    };
    format!("http://{host}:{port}")
}

// Both Settings actions perform a read-modify-replace on the same YAML.
// Serialize them from the first read through publication.
static CONFIG_EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    let _edit = CONFIG_EDIT.lock().unwrap_or_else(|p| p.into_inner());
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
        crate::paths::replace_private(path, bytes)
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
    let _edit = CONFIG_EDIT.lock().unwrap_or_else(|p| p.into_inner());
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

/// The supported YAML subset uses a comment only after whitespace and
/// outside a quoted scalar. Keep indentation and leave the suffix untouched.
fn yaml_code(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut separated = true;
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if escaped {
            escaped = false;
        } else if let Some(q) = quote {
            if c == '\'' && q == '\'' && chars.peek().is_some_and(|(_, ch)| *ch == '\'') {
                chars.next();
            } else if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                escaped = true;
            }
        } else if separated && c == '#' {
            return line[..i].trim_end();
        } else if separated && matches!(c, '\'' | '"') {
            quote = Some(c);
        }
        separated = c.is_whitespace();
    }
    line.trim_end()
}

fn yaml_suffix(line: &str) -> &str {
    &line[yaml_code(line).len()..]
}

fn block_end(lines: &[&str], parent: usize, limit: usize) -> usize {
    (parent + 1..limit)
        .find(|&i| {
            !yaml_code(lines[i]).is_empty() && indent_of(lines[i]) <= indent_of(lines[parent])
        })
        .unwrap_or(limit)
}

fn child_indent(lines: &[&str], parent: usize, end: usize) -> usize {
    lines[parent + 1..end]
        .iter()
        .find(|line| !yaml_code(line).is_empty())
        .map_or(indent_of(lines[parent]) + 2, |line| indent_of(line))
}

fn key_scalar(value: &str) -> Option<String> {
    if value.starts_with('"') {
        serde_json::from_str(value).ok()
    } else if value.starts_with('\'') {
        let inner = value.strip_prefix('\'')?.strip_suffix('\'')?;
        Some(inner.replace("''", "'"))
    } else if value.starts_with(['|', '>', '[', '{', '&', '*', '!']) {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Enable `platforms.api_server` + ensure `extra.key` via a conservative
/// line edit (same philosophy as [`enable_in_config_text`]): only bare
/// block-style keys are edited; anything exotic → [`ApiEdit::Unsupported`].
pub fn ensure_api_server_text(existing: &str, gen_key: impl Fn() -> String) -> ApiEdit {
    let eol = eol_of(existing);
    let normalized = existing.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let platforms_idx = lines
        .iter()
        .position(|line| yaml_code(line).starts_with("platforms:"));
    if platforms_idx.is_some_and(|i| yaml_code(lines[i]) != "platforms:") {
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

    let end = block_end(&lines, pidx, lines.len());
    let platform_indent = child_indent(&lines, pidx, end);
    let api_idx = (pidx + 1..end).find(|&i| {
        indent_of(lines[i]) == platform_indent
            && yaml_code(lines[i]).trim_start().starts_with("api_server:")
    });
    if api_idx.is_some_and(|i| yaml_code(lines[i]).trim_start() != "api_server:") {
        return ApiEdit::Unsupported;
    }

    let mut out_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

    let Some(aidx) = api_idx else {
        // platforms: exists, api_server doesn't — insert the whole sub-block.
        let key = gen_key();
        let pad = " ".repeat(platform_indent);
        out_lines.insert(pidx + 1, format!("{pad}api_server:"));
        out_lines.insert(pidx + 2, format!("{pad}  enabled: true"));
        out_lines.insert(pidx + 3, format!("{pad}  extra:"));
        out_lines.insert(pidx + 4, format!("{pad}    key: \"{key}\""));
        return finish_api(out_lines.join("\n"), eol, key);
    };

    let a_end = block_end(&lines, aidx, end);
    let api_indent = child_indent(&lines, aidx, a_end);
    let child = |name: &str| {
        (aidx + 1..a_end).find(|&i| {
            indent_of(lines[i]) == api_indent && yaml_code(lines[i]).trim_start().starts_with(name)
        })
    };
    let enabled_idx = child("enabled:");
    let extra_idx = child("extra:");

    // Plan edits on ORIGINAL indices; apply bottom-up so nothing shifts.
    let mut replaces: Vec<(usize, String)> = Vec::new();
    let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();

    match enabled_idx {
        Some(ei) => {
            let val = yaml_code(lines[ei])
                .trim_start()
                .trim_start_matches("enabled:")
                .trim();
            match val {
                "true" => {}
                "false" => {
                    let pad = " ".repeat(indent_of(lines[ei]));
                    replaces.push((ei, format!("{pad}enabled: true{}", yaml_suffix(lines[ei]))));
                }
                _ => return ApiEdit::Unsupported,
            }
        }
        None => {
            let pad = " ".repeat(api_indent);
            inserts.push((aidx, vec![format!("{pad}enabled: true")]));
        }
    }

    let key = match extra_idx {
        Some(xi) => {
            let after = yaml_code(lines[xi])
                .trim_start()
                .trim_start_matches("extra:")
                .trim();
            if !after.is_empty() {
                return ApiEdit::Unsupported; // extra: {...}
            }
            let x_end = block_end(&lines, xi, a_end);
            let key_indent = child_indent(&lines, xi, x_end);
            let key_idx = (xi + 1..x_end).find(|&i| {
                indent_of(lines[i]) == key_indent
                    && yaml_code(lines[i]).trim_start().starts_with("key:")
            });
            match key_idx {
                Some(ki) => {
                    let value = yaml_code(lines[ki])
                        .trim_start()
                        .trim_start_matches("key:")
                        .trim();
                    let Some(val) = key_scalar(value) else {
                        return ApiEdit::Unsupported;
                    };
                    if val.is_empty() {
                        let key = gen_key();
                        let pad = " ".repeat(indent_of(lines[ki]));
                        replaces
                            .push((ki, format!("{pad}key: \"{key}\"{}", yaml_suffix(lines[ki]))));
                        key
                    } else {
                        val
                    }
                }
                None => {
                    let key = gen_key();
                    let pad = " ".repeat(key_indent);
                    inserts.push((xi, vec![format!("{pad}key: \"{key}\"")]));
                    key
                }
            }
        }
        None => {
            let key = gen_key();
            let pad = " ".repeat(api_indent);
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
    ApiEdit::Updated(with_eol(text, eol), key)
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

    let plugins_idx = lines
        .iter()
        .position(|line| yaml_code(line).starts_with("plugins:"));
    if plugins_idx.is_some_and(|i| yaml_code(lines[i]) != "plugins:") {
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

    let end = block_end(&lines, pidx, lines.len());
    let plugin_indent = child_indent(&lines, pidx, end);
    let enabled_idx = (pidx + 1..end).find(|&i| {
        indent_of(lines[i]) == plugin_indent
            && yaml_code(lines[i]).trim_start().starts_with("enabled:")
    });

    let mut out_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

    match enabled_idx {
        None => {
            // `plugins:` exists but no `enabled:` — insert both lines right
            // after the `plugins:` line.
            let pad = " ".repeat(plugin_indent);
            out_lines.insert(pidx + 1, format!("{pad}enabled:"));
            out_lines.insert(pidx + 2, format!("{pad}  - suflyor"));
        }
        Some(eidx) => {
            let eline = &lines[eidx];
            let e_indent = indent_of(eline);
            let after_colon = yaml_code(eline)
                .trim_start()
                .trim_start_matches("enabled:")
                .trim();
            if after_colon == "[]" {
                // Empty flow list → convert to a block list with our item.
                let pad = " ".repeat(e_indent);
                out_lines[eidx] = format!("{pad}enabled:{}", yaml_suffix(eline));
                out_lines.insert(eidx + 1, format!("{pad}  - suflyor"));
                return finish(out_lines.join("\n"), eol);
            }
            if !after_colon.is_empty() {
                // Non-empty flow list / scalar — refuse to guess.
                return EnableEdit::Unsupported;
            }
            // YAML allows list dashes at the same indent as the key.
            let mut item_indent: Option<usize> = None;
            let mut last_item = eidx;
            for (i, line) in lines.iter().enumerate().take(end).skip(eidx + 1) {
                let code = yaml_code(line);
                if code.is_empty() {
                    continue;
                }
                let ind = indent_of(line);
                let entry = code.trim_start().strip_prefix("- ");
                if ind < e_indent || (ind == e_indent && entry.is_none()) {
                    break;
                }
                let Some(item) = entry else {
                    return EnableEdit::Unsupported;
                };
                if *item_indent.get_or_insert(ind) != ind {
                    return EnableEdit::Unsupported;
                }
                if item.trim().trim_matches('"').trim_matches('\'') == "suflyor" {
                    return EnableEdit::AlreadyEnabled;
                }
                last_item = i;
            }
            let pad = " ".repeat(item_indent.unwrap_or(e_indent + 2));
            out_lines.insert(last_item + 1, format!("{pad}- suflyor"));
        }
    }
    finish(out_lines.join("\n"), eol)
}

/// Re-apply the original EOL style and wrap as `Updated`.
fn finish(text: String, eol: &str) -> EnableEdit {
    EnableEdit::Updated(with_eol(text, eol))
}

fn with_eol(mut t: String, eol: &str) -> String {
    if !t.ends_with('\n') {
        t.push('\n');
    }
    if eol == "\r\n" {
        t = t.replace('\n', "\r\n");
    }
    t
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
    fn unix_mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn env_file_is_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let fresh = temp.path().join("fresh.env");
        sync_env(&fresh, "", "SUFLYOR_BRIDGE_TOKEN=a\n").unwrap();
        assert_eq!(unix_mode(&fresh), 0o600, "a new .env must be owner-only");

        // A file that already exists with a wider mode is tightened, not just rewritten.
        let wide = temp.path().join("wide.env");
        std::fs::write(&wide, "OLD=1\n").unwrap();
        std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(0o644)).unwrap();
        sync_env(&wide, "OLD=1\n", "SUFLYOR_BRIDGE_TOKEN=b\n").unwrap();
        assert_eq!(unix_mode(&wide), 0o600, "an existing .env is tightened");
        let text = std::fs::read_to_string(&wide).unwrap();
        assert_eq!(text, "SUFLYOR_BRIDGE_TOKEN=b\n");

        // An install that changes nothing still restricts a file left wide by an old version.
        std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(0o644)).unwrap();
        sync_env(&wide, &text, &text).unwrap();
        assert_eq!(unix_mode(&wide), 0o600, "an unchanged .env is tightened");
        // Nothing to restrict when the file does not exist and nothing is to be written.
        sync_env(&temp.path().join("absent.env"), "", "").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn config_yaml_permissions_follow_both_hermes_entry_points() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let home = config_fixture_home();
        let path = home.path().join("config.yaml");
        let widen = || {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        };
        let install = || install_plugin_at(home.path(), "http://127.0.0.1:8654", "fixture-token");
        let ensure = || ensure_api_server_at(&path, || "fixture-api-key".to_string());

        assert_eq!(install().unwrap(), PluginInstalled::Enabled);
        assert_eq!(unix_mode(&path), 0o600);
        widen();
        assert_eq!(ensure().unwrap(), ("fixture-api-key".to_string(), true));
        assert_eq!(unix_mode(&path), 0o600);

        let configured = std::fs::read(&path).unwrap();
        let configured_inode = std::fs::metadata(&path).unwrap().ino();
        widen();
        assert_eq!(install().unwrap(), PluginInstalled::Updated);
        assert_eq!(unix_mode(&path), 0o600);
        widen();
        assert_eq!(ensure().unwrap(), ("fixture-api-key".to_string(), false));
        assert_eq!(unix_mode(&path), 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), configured);
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), configured_inode);

        // The API path can create YAML before the installer is ever used.
        std::fs::remove_file(&path).unwrap();
        assert!(ensure().unwrap().1);
        assert_eq!(unix_mode(&path), 0o600);
        widen();
        assert_eq!(install().unwrap(), PluginInstalled::Enabled);
        assert_eq!(unix_mode(&path), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn config_yaml_rejects_links_and_fifo_without_touching_third_party_files() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{symlink, PermissionsExt};

        let home = config_fixture_home();
        let path = home.path().join("config.yaml");
        let target = home.path().join("shared.yaml");
        let missing = home.path().join("missing.yaml");
        let configured = "plugins:\n  enabled:\n    - suflyor\nplatforms:\n  api_server:\n    enabled: true\n    extra:\n      key: fixture\n";
        std::fs::write(&target, configured).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();

        let assert_refused = || {
            let install = install_plugin_at(home.path(), "http://127.0.0.1:8654", "fixture-token");
            assert!(matches!(install, Err(HermesError::Io(p, _)) if p == path));
            let server = ensure_api_server_at(&path, || "fixture-api-key".to_string());
            assert!(matches!(server, Err(HermesError::Io(p, _)) if p == path));
        };
        symlink(&target, &path).unwrap();
        assert_refused();
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        std::fs::remove_file(&path).unwrap();

        symlink(&missing, &path).unwrap();
        assert_refused();
        assert_eq!(std::fs::read_link(&path).unwrap(), missing);
        assert!(!missing.exists());
        std::fs::remove_file(&path).unwrap();

        std::fs::hard_link(&target, &path).unwrap();
        assert_refused();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), configured);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), configured);
        assert_eq!(unix_mode(&target), 0o644);

        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a NUL-terminated path in the test's private directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_refused();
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

    #[cfg(unix)]
    #[test]
    fn config_yaml_can_use_a_symlinked_hermes_home() {
        let home = config_fixture_home();
        let temp = tempfile::tempdir().unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(home.path(), &alias).unwrap();

        let result = ensure_api_server_at(&alias.join("config.yaml"), || "fixture".into()).unwrap();
        assert_eq!(result, ("fixture".into(), true));
        assert_eq!(unix_mode(&home.path().join("config.yaml")), 0o600);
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

    #[test]
    fn embedded_plugin_files_nonempty() {
        assert!(PLUGIN_YAML.contains("name: suflyor"));
        assert!(PLUGIN_INIT.contains("def register(ctx)"));
    }

    #[test]
    fn env_merge_appends_when_missing() {
        let out = merge_env_text("FOO=1\n", "http://127.0.0.1:8654", "tok123");
        assert!(out.contains("FOO=1\n"));
        assert!(out.contains("SUFLYOR_BRIDGE_URL=http://127.0.0.1:8654\n"));
        assert!(out.contains("SUFLYOR_BRIDGE_TOKEN=tok123\n"));
    }

    #[test]
    fn env_merge_replaces_in_place_and_is_idempotent() {
        let old = "A=1\nSUFLYOR_BRIDGE_URL=http://old:1\nB=2\nSUFLYOR_BRIDGE_TOKEN=oldtok\n";
        let out = merge_env_text(old, "http://127.0.0.1:9000", "newtok");
        assert_eq!(
            out,
            "A=1\nSUFLYOR_BRIDGE_URL=http://127.0.0.1:9000\nB=2\nSUFLYOR_BRIDGE_TOKEN=newtok\n"
        );
        let again = merge_env_text(&out, "http://127.0.0.1:9000", "newtok");
        assert_eq!(again, out);
    }

    #[test]
    fn env_merge_preserves_crlf() {
        let old = "A=1\r\n";
        let out = merge_env_text(old, "http://127.0.0.1:8654", "t");
        assert!(out.contains("\r\n"));
        assert!(!out.replace("\r\n", "").contains('\r'));
        assert!(out.contains("SUFLYOR_BRIDGE_TOKEN=t\r\n"));
    }

    #[test]
    fn config_append_when_no_plugins_key() {
        let out = enable_in_config_text("agent:\n  model: x\n");
        let EnableEdit::Updated(t) = out else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "agent:\n  model: x\nplugins:\n  enabled:\n    - suflyor\n"
        );
    }

    #[test]
    fn config_create_when_empty() {
        let EnableEdit::Updated(t) = enable_in_config_text("") else {
            panic!("expected Updated")
        };
        assert_eq!(t, "plugins:\n  enabled:\n    - suflyor\n");
    }

    #[test]
    fn config_inserts_into_existing_enabled_list() {
        let src = "plugins:\n  enabled:\n    - other\n  disabled: []\ntop: 1\n";
        let EnableEdit::Updated(t) = enable_in_config_text(src) else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "plugins:\n  enabled:\n    - other\n    - suflyor\n  disabled: []\ntop: 1\n"
        );
    }

    #[test]
    fn config_adds_enabled_under_bare_plugins() {
        let src = "plugins:\n  disabled:\n    - x\n";
        let EnableEdit::Updated(t) = enable_in_config_text(src) else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "plugins:\n  enabled:\n    - suflyor\n  disabled:\n    - x\n"
        );
    }

    #[test]
    fn config_already_enabled_detected() {
        let src = "plugins:\n  enabled:\n    - suflyor\n";
        assert_eq!(enable_in_config_text(src), EnableEdit::AlreadyEnabled);
        // Quoted form too.
        let src2 = "plugins:\n  enabled:\n    - \"suflyor\"\n";
        assert_eq!(enable_in_config_text(src2), EnableEdit::AlreadyEnabled);
    }

    #[test]
    fn config_empty_flow_list_converted() {
        let src = "plugins:\n  enabled: []\n";
        let EnableEdit::Updated(t) = enable_in_config_text(src) else {
            panic!("expected Updated")
        };
        assert_eq!(t, "plugins:\n  enabled:\n    - suflyor\n");
    }

    #[test]
    fn config_flow_forms_unsupported() {
        assert_eq!(
            enable_in_config_text("plugins: {enabled: [a]}\n"),
            EnableEdit::Unsupported
        );
        assert_eq!(
            enable_in_config_text("plugins:\n  enabled: [a, b]\n"),
            EnableEdit::Unsupported
        );
    }

    #[test]
    fn config_crlf_preserved() {
        let src = "top: 1\r\n";
        let EnableEdit::Updated(t) = enable_in_config_text(src) else {
            panic!("expected Updated")
        };
        assert_eq!(t, "top: 1\r\nplugins:\r\n  enabled:\r\n    - suflyor\r\n");
    }

    #[test]
    fn config_block_ends_at_next_top_level_key() {
        // `enabled:` belongs to ANOTHER top-level key after plugins — the
        // scan must not cross into it.
        let src = "plugins:\n  disabled: []\nother:\n  enabled:\n    - x\n";
        let EnableEdit::Updated(t) = enable_in_config_text(src) else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "plugins:\n  enabled:\n    - suflyor\n  disabled: []\nother:\n  enabled:\n    - x\n"
        );
    }

    fn genkey() -> String {
        "GENKEY".to_string()
    }

    #[test]
    fn api_appends_block_to_stock_config() {
        // The stock hermes config has NO uncommented `platforms:` — only the
        // commented example block (mirrors the real 73KB template).
        let src = "agent:\n  model: x\n#   platforms:\n#     api_server:\n#       enabled: true\n";
        let ApiEdit::Updated(t, key) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(key, "GENKEY");
        assert!(t.ends_with(
            "platforms:\n  api_server:\n    enabled: true\n    extra:\n      key: \"GENKEY\"\n"
        ));
        assert!(t.contains("#   platforms:")); // comments untouched
    }

    #[test]
    fn api_inserts_under_existing_platforms() {
        let src = "platforms:\n  telegram:\n    enabled: true\ntop: 1\n";
        let ApiEdit::Updated(t, _) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "platforms:\n  api_server:\n    enabled: true\n    extra:\n      key: \"GENKEY\"\n  telegram:\n    enabled: true\ntop: 1\n"
        );
    }

    #[test]
    fn api_flips_enabled_false_keeps_key() {
        let src =
            "platforms:\n  api_server:\n    enabled: false\n    extra:\n      key: \"OLDKEY\"\n";
        let ApiEdit::Updated(t, key) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(key, "OLDKEY");
        assert!(t.contains("    enabled: true\n"));
        assert!(t.contains("key: \"OLDKEY\""));
    }

    #[test]
    fn api_ready_when_all_set() {
        let src = "platforms:\n  api_server:\n    enabled: true\n    extra:\n      key: mykey\n";
        assert_eq!(
            ensure_api_server_text(src, genkey),
            ApiEdit::Ready("mykey".to_string())
        );
    }

    #[test]
    fn api_inserts_missing_enabled_keeps_key() {
        let src = "platforms:\n  api_server:\n    extra:\n      key: \"K1\"\n";
        let ApiEdit::Updated(t, key) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(key, "K1");
        assert!(t.contains("    enabled: true\n"));
    }

    #[test]
    fn api_fills_empty_key() {
        let src = "platforms:\n  api_server:\n    enabled: true\n    extra:\n      key: \"\"\n";
        let ApiEdit::Updated(t, key) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(key, "GENKEY");
        assert!(t.contains("      key: \"GENKEY\"\n"));
    }

    #[test]
    fn api_missing_extra_added() {
        let src = "platforms:\n  api_server:\n    enabled: true\n";
        let ApiEdit::Updated(t, _) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert_eq!(
            t,
            "platforms:\n  api_server:\n    extra:\n      key: \"GENKEY\"\n    enabled: true\n"
        );
    }

    #[test]
    fn api_flow_forms_unsupported() {
        assert_eq!(
            ensure_api_server_text("platforms: {api_server: {enabled: true}}\n", genkey),
            ApiEdit::Unsupported
        );
        assert_eq!(
            ensure_api_server_text(
                "platforms:\n  api_server:\n    enabled: true\n    extra: {key: x}\n",
                genkey
            ),
            ApiEdit::Unsupported
        );
        assert_eq!(
            ensure_api_server_text("platforms:\n  api_server:\n    enabled: maybe\n", genkey),
            ApiEdit::Unsupported
        );
    }

    #[test]
    fn api_crlf_preserved() {
        let src = "top: 1\r\n";
        let ApiEdit::Updated(t, _) = ensure_api_server_text(src, genkey) else {
            panic!("expected Updated")
        };
        assert!(t.contains("platforms:\r\n  api_server:\r\n"));
    }

    #[test]
    fn indentless_list_and_comments_keep_the_original_plugin_settings() {
        let src = "plugins:\n# retained\n  enabled:\n  - old\n# still in list\n  - other\n  disabled: []\n";
        let EnableEdit::Updated(text) = enable_in_config_text(src) else {
            panic!("expected update")
        };
        assert_eq!(text, src.replace("  disabled:", "  - suflyor\n  disabled:"));
        assert_eq!(enable_in_config_text(&text), EnableEdit::AlreadyEnabled);
        let nested = "plugins:\n    entries:\n        item:\n            enabled: true\n";
        let EnableEdit::Updated(text) = enable_in_config_text(nested) else {
            panic!("expected direct list")
        };
        assert!(text.contains("plugins:\n    enabled:\n      - suflyor\n    entries:"));
        assert!(text.ends_with("            enabled: true\n"));
    }

    #[test]
    fn only_direct_api_fields_change_and_quoted_hashes_are_data() {
        for (literal, expected) in [
            ("\"test # value\"", "test # value"),
            ("'test # value'", "test # value"),
            ("'it''s # data'", "it's # data"),
            ("fixture#part", "fixture#part"),
        ] {
            let src = format!("platforms:\n# block\n  api_server:\n    extra:\n      enabled: true\n      nested:\n        key: unrelated\n# note\n      key: {literal} # keep\n    enabled: false # direct\n");
            let ApiEdit::Updated(text, key) = ensure_api_server_text(&src, genkey) else {
                panic!("expected update")
            };
            assert_eq!(key, expected);
            assert_eq!(text, src.replace("false # direct", "true # direct"));
            assert_eq!(
                ensure_api_server_text(&text, genkey),
                ApiEdit::Ready(expected.into())
            );
        }
    }

    #[test]
    fn concurrent_setup_actions_preserve_both_edits() {
        let home = config_fixture_home();
        let path = home.path().join("config.yaml");
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                install_plugin_at(home.path(), "http://127.0.0.1:8654", "fixture").unwrap();
            });
            scope.spawn(|| {
                start.wait();
                ensure_api_server_at(&path, genkey).unwrap();
            });
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(enable_in_config_text(&text), EnableEdit::AlreadyEnabled);
        assert_eq!(
            ensure_api_server_text(&text, genkey),
            ApiEdit::Ready(genkey())
        );
    }

    #[test]
    fn bridge_url_host_selection() {
        assert_eq!(bridge_url_for_env("::1", 8654), "http://[::1]:8654");
        assert_eq!(bridge_url_for_env("::", 8654), "http://[::1]:8654");
        assert_eq!(
            bridge_url_for_env("2001:db8::1", 9000),
            "http://[2001:db8::1]:9000"
        );
        assert_eq!(bridge_url_for_env("", 8654), "http://127.0.0.1:8654");
        assert_eq!(
            bridge_url_for_env("127.0.0.1", 8654),
            "http://127.0.0.1:8654"
        );
        assert_eq!(bridge_url_for_env("0.0.0.0", 8654), "http://127.0.0.1:8654");
        assert_eq!(
            bridge_url_for_env("100.64.0.5", 9000),
            "http://100.64.0.5:9000"
        );
    }
}
