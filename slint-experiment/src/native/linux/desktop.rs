//! Native Hyprland transport and per-config command socket.

use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

type Error = Box<dyn std::error::Error>;

pub fn hypr(args: &[&str]) -> Result<String, Error> {
    let output = Command::new("timeout")
        .args(["--signal=KILL", "2s", "hyprctl"])
        .args(args)
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("Hyprland request failed".into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
pub fn property(window: &str, name: &str) -> Result<serde_json::Value, Error> {
    let value: serde_json::Value = serde_json::from_str(&hypr(&["-j", "getprop", window, name])?)?;
    value
        .get(name)
        .cloned()
        .ok_or_else(|| "compositor property unavailable".into())
}
pub fn set_property(window: &str, name: &str, value: &str) -> Result<(), Error> {
    let lua = format!(
        "hl.dsp.window.set_prop({{window={},prop={},value={}}})",
        serde_json::to_string(window)?,
        serde_json::to_string(name)?,
        serde_json::to_string(value)?
    );
    if hypr(&["dispatch", &lua])?.trim() != "ok" {
        return Err("compositor property rejected".into());
    }
    Ok(())
}
pub fn query(name: &str) -> Result<serde_json::Value, Error> {
    Ok(serde_json::from_str(&hypr(&["-j", name])?)?)
}
pub fn dispatch(action: &str, value: &str) -> Result<(), Error> {
    let lua = match action {
        "movewindowpixel" | "resizewindowpixel" => {
            let (coords, window) = value.rsplit_once(',').ok_or("missing window selector")?;
            let mut nums = coords.trim_start_matches("exact ").split_whitespace();
            let x = nums.next().ok_or("missing x")?.parse::<i32>()?;
            let y = nums.next().ok_or("missing y")?.parse::<i32>()?;
            let method = if action == "movewindowpixel" {
                "move"
            } else {
                "resize"
            };
            format!(
                "hl.dsp.window.{method}({{window={},x={x},y={y}}})",
                serde_json::to_string(window)?
            )
        }
        "setfloating" => format!(
            "hl.dsp.window.float({{window={},action=\"on\"}})",
            serde_json::to_string(value)?
        ),
        "focuswindow" => format!("hl.dsp.focus({{window={}}})", serde_json::to_string(value)?),
        "pin" => format!(
            "hl.dsp.window.pin({{window={}}})",
            serde_json::to_string(value)?
        ),
        _ => return Err("unsupported native compositor operation".into()),
    };
    let answer = hypr(&["dispatch", &lua])?;
    if answer.trim() != "ok" {
        return Err("Hyprland action was rejected".into());
    }
    Ok(())
}

fn socket_path() -> Result<PathBuf, Error> {
    let runtime =
        std::env::var_os("XDG_RUNTIME_DIR").ok_or("Wayland runtime directory unavailable")?;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::home_dir().map(|p| p.join(".config")))
        .ok_or("configuration directory unavailable")?;
    let hash = Sha256::digest(config.as_os_str().as_encoded_bytes());
    let suffix: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    Ok(PathBuf::from(runtime).join(format!("suflyor-{suffix}.sock")))
}

pub fn send_command(value: &str) -> Result<(), Error> {
    if value.is_empty()
        || value.len() > 80
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Suflyor command").into());
    }
    let socket = UnixDatagram::unbound()?;
    socket.set_write_timeout(Some(std::time::Duration::from_millis(200)))?;
    socket
        .send_to(value.as_bytes(), socket_path()?)
        .map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) {
                let ui_is_ru = overlay_backend::config::load().ui_is_ru();
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    if ui_is_ru {
                        "Очередь команд Suflyor заполнена (тайм-аут 200 мс); повторите команду."
                    } else {
                        "Suflyor command queue is full (200 ms timeout); retry the command."
                    },
                )
            } else {
                error
            }
        })?;
    Ok(())
}

pub fn command_error(error: &(dyn std::error::Error + 'static)) -> String {
    match error.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            "Suflyor is not running".into()
        }
        Some(io::ErrorKind::TimedOut | io::ErrorKind::InvalidInput) => error.to_string(),
        _ => {
            "Could not send the Suflyor command. Check the desktop session and permissions.".into()
        }
    }
}

struct CommandSocket {
    socket: UnixDatagram,
    path: PathBuf,
    events: UnixStream,
    pending: Vec<u8>,
}

fn take_config_reload(pending: &mut Vec<u8>) -> bool {
    let mut reloaded = false;
    while let Some(end) = pending.iter().position(|&b| b == b'\n') {
        reloaded |= &pending[..end] == b"configreloaded>>";
        pending.drain(..=end);
    }
    // An incomplete unrelated event must not grow the input buffer indefinitely.
    if pending.len() > 8192 {
        pending.clear();
    }
    reloaded
}
impl Drop for CommandSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
static SOCKET: OnceLock<Mutex<Option<CommandSocket>>> = OnceLock::new();

pub fn listen() -> Result<(), Error> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("Wayland runtime unavailable")?;
    let signature =
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").ok_or("Hyprland instance unavailable")?;
    let events = UnixStream::connect(
        PathBuf::from(runtime)
            .join("hypr")
            .join(signature)
            .join(".socket2.sock"),
    )?;
    events.set_nonblocking(true)?;
    let path = socket_path()?;
    if path.exists() {
        if UnixDatagram::unbound()?.connect(&path).is_ok() {
            return Err("Suflyor command socket is busy".into());
        }
        std::fs::remove_file(&path)?;
    }
    let socket = UnixDatagram::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    socket.set_nonblocking(true)?;
    let mut slot = SOCKET
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "command socket lock failed")?;
    *slot = Some(CommandSocket {
        socket,
        path,
        events,
        pending: Vec::new(),
    });
    Ok(())
}

pub fn close() {
    if let Ok(owner) = binding_owner() {
        if let Ok(existing) = query("binds") {
            if let Some(bindings) = existing.as_array() {
                let script = unbind_script(bindings, &owner);
                // One request for every binding: a slow compositor reply per
                // binding used to push the service stop past its time limit.
                if !script.is_empty() {
                    let _ = hypr(&["eval", &script]);
                }
            }
        }
    }
    if let Some(slot) = SOCKET.get() {
        let _ = slot.lock().map(|mut slot| slot.take());
    }
}

fn matches_chord(bind: &serde_json::Value, mods: u64, key: &str) -> bool {
    bind["key"]
        .as_str()
        .is_some_and(|k| k.eq_ignore_ascii_case(key))
        && bind["modmask"].as_u64() == Some(mods)
}

fn occupied(bindings: &[serde_json::Value], owner: &str, mods: u64, key: &str) -> bool {
    bindings
        .iter()
        .any(|b| matches_chord(b, mods, key) && b["description"].as_str() != Some(owner))
}

fn unbind_script(bindings: &[serde_json::Value], owner: &str) -> String {
    let mut script = String::new();
    let mut seen = std::collections::HashSet::new();
    for bind in bindings
        .iter()
        .filter(|b| b["description"].as_str() == Some(owner))
    {
        let Some(key) = bind["key"].as_str() else {
            continue;
        };
        let mask = bind["modmask"].as_u64().unwrap_or(0);
        // hl.unbind is chord-wide, including the release. Never remove
        // another program's binding, even if it appeared after startup.
        if mask & !(64 | 1 | 4 | 8) != 0
            || occupied(bindings, owner, mask, key)
            || !seen.insert((mask, key.to_ascii_uppercase()))
        {
            continue;
        }
        let mut parts = Vec::new();
        for (bit, name) in [(64, "SUPER"), (1, "SHIFT"), (4, "CTRL"), (8, "ALT")] {
            if mask & bit != 0 {
                parts.push(name);
            }
        }
        parts.push(key);
        if let Ok(key) = serde_json::to_string(&parts.join(" + ")) {
            script.push_str(&format!("hl.unbind({key});"));
        }
    }
    script
}

pub fn receive() -> Option<String> {
    let mut slot = SOCKET.get()?.lock().ok()?;
    let owner = slot.as_mut()?;
    next_message(&owner.socket, &mut owner.events, &mut owner.pending)
}

fn next_message(
    socket: &UnixDatagram,
    events: &mut UnixStream,
    pending: &mut Vec<u8>,
) -> Option<String> {
    // A reload must invalidate the old bindings before processing delayed
    // datagrams already waiting on the separate command socket.
    let mut buffer = [0u8; 4096];
    if let Ok(n) = events.read(&mut buffer) {
        pending.extend_from_slice(&buffer[..n]);
    }
    if take_config_reload(pending) {
        return Some("config-reloaded".to_string());
    }
    let mut command = [0u8; 81];
    let n = socket.recv(&mut command).ok()?;
    (n <= 80)
        .then(|| std::str::from_utf8(&command[..n]).ok().map(str::to_owned))
        .flatten()
}

fn binding_owner() -> Result<String, Error> {
    let path = socket_path()?;
    Ok(path
        .file_stem()
        .ok_or("command identity unavailable")?
        .to_string_lossy()
        .into_owned())
}

pub fn uninstall_binding(keys: &str) -> Result<(), Error> {
    let owner = binding_owner()?;
    let (mods, key) = binding_parts(keys);
    let existing = query("binds")?;
    let existing = existing.as_array().ok_or("invalid compositor bindings")?;
    let owned = |b: &serde_json::Value| {
        matches_chord(b, mods, key) && b["description"].as_str() == Some(&owner)
    };
    if !existing.iter().any(owned) {
        return Ok(());
    }
    if occupied(existing, &owner, mods, key) {
        return Err("shared compositor binding".into());
    }
    hypr(&[
        "eval",
        &format!("hl.unbind({});", serde_json::to_string(keys)?),
    ])?;
    let remaining = query("binds")?;
    if remaining
        .as_array()
        .ok_or("invalid compositor bindings")?
        .iter()
        .any(owned)
    {
        return Err("compositor did not release shortcut".into());
    }
    Ok(())
}

fn edge_installed(
    actual: &[serde_json::Value],
    owner: &str,
    mods: u64,
    key: &str,
    release: bool,
) -> bool {
    !occupied(actual, owner, mods, key)
        && actual.iter().any(|b| {
            matches_chord(b, mods, key)
                && b["description"].as_str() == Some(owner)
                && b["release"].as_bool().unwrap_or(false) == release
        })
}

fn all_edges_installed(
    actual: &[serde_json::Value],
    owner: &str,
    required: &[(String, String)],
) -> bool {
    required.iter().all(|(keys, _)| {
        let (mods, key) = binding_parts(keys);
        edge_installed(actual, owner, mods, key, keys.ends_with("@release"))
    })
}

/// Recheck both PTT edges after an ambiguous unbind, without removing an
/// intact shortcut or assuming that a missing readback means success.
pub fn bindings_intact(required: &[(String, String)]) -> Result<bool, Error> {
    let owner = binding_owner()?;
    let actual = query("binds")?;
    let actual = actual.as_array().ok_or("invalid compositor bindings")?;
    Ok(all_edges_installed(actual, &owner, required))
}

pub fn install_bindings(
    bindings: &[(String, String)],
    replace_all: bool,
) -> Result<Vec<String>, Error> {
    let owner = binding_owner()?;
    let binary = std::env::current_exe()?;
    let quoted = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        dirs::home_dir()
            .unwrap_or_default()
            .join(".config")
            .to_string_lossy()
            .into_owned()
    });
    let command = format!(
        "env XDG_CONFIG_HOME={} {} --command ",
        quoted(&config),
        quoted(&binary.to_string_lossy())
    );
    let existing = query("binds")?;
    let existing = existing.as_array().ok_or("invalid compositor bindings")?;
    let mut requested = Vec::new();
    let mut script = if replace_all {
        unbind_script(existing, &owner)
    } else {
        String::new()
    };
    for (keys, action) in bindings {
        let (mods, key) = binding_parts(keys);
        if occupied(existing, &owner, mods, key) {
            continue;
        }
        let release = keys.ends_with("@release");
        let keys = keys.trim_end_matches("@release");
        if !replace_all && !release && existing.iter().any(|b| matches_chord(b, mods, key)) {
            script.push_str(&format!("hl.unbind({});", serde_json::to_string(keys)?));
        }
        let lua = format!(
            "hl.bind({}, hl.dsp.exec_cmd({}), {{ description = {}, release = {} }})",
            serde_json::to_string(keys)?,
            serde_json::to_string(&format!("{command}{action}"))?,
            serde_json::to_string(&owner)?,
            release
        );
        script.push_str(&lua);
        script.push(';');
        requested.push((mods, key, release, action));
    }
    if script.is_empty() {
        return Ok(Vec::new());
    }
    hypr(&["eval", &script])?;
    // An accepted batch may contain an unsupported key or just half of a
    // push-to-talk pair. Report exactly what the compositor retained.
    let actual = query("binds")?;
    let actual = actual.as_array().ok_or("invalid compositor bindings")?;
    Ok(requested
        .into_iter()
        .filter_map(|(mods, key, release, action)| {
            edge_installed(actual, &owner, mods, key, release).then(|| action.clone())
        })
        .collect())
}

fn binding_parts(keys: &str) -> (u64, &str) {
    let mut mods = 0;
    let mut key = "";
    for part in keys.trim_end_matches("@release").split(" + ") {
        match part {
            "SHIFT" => mods |= 1,
            "CTRL" => mods |= 4,
            "ALT" => mods |= 8,
            "SUPER" => mods |= 64,
            _ => key = part,
        }
    }
    (mods, key)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::{
        all_edges_installed, command_error, next_message, send_command, take_config_reload,
        unbind_script,
    };
    use std::io::{self, Write};
    use std::os::unix::net::{UnixDatagram, UnixStream};

    #[test]
    fn invalid_arguments_and_transport_errors_are_not_an_absent_host() {
        for bad in ["", "two words", &"x".repeat(81)] {
            let error = send_command(bad).unwrap_err();
            assert_eq!(command_error(&*error), "invalid Suflyor command");
        }
        let missing = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(command_error(&missing), "Suflyor is not running");
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(command_error(&denied).contains("permissions"));
    }

    #[test]
    fn reload_precedes_a_delayed_datagram_already_in_the_command_queue() {
        let (socket, sender) = UnixDatagram::pair().unwrap();
        let (mut events, mut compositor) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        events.set_nonblocking(true).unwrap();
        let mut pending = Vec::new();
        sender.send(b"key-30-1-ptt-mic-down").unwrap();
        compositor.write_all(b"configreloaded>>\n").unwrap();
        let mut receive = || next_message(&socket, &mut events, &mut pending);
        assert_eq!(receive().as_deref(), Some("config-reloaded"));
        assert_eq!(receive().as_deref(), Some("key-30-1-ptt-mic-down"));
        assert_eq!(receive(), None);
    }

    #[test]
    fn recovery_requires_both_exclusively_owned_recording_edges() {
        let owner = "suflyor-a";
        let required = [
            ("SUPER + F9".into(), "key-30-1-ptt-mic-down".into()),
            ("SUPER + F9@release".into(), "key-30-1-ptt-mic-up".into()),
        ];
        let mut actual = vec![serde_json::json!({
            "key": "F9", "modmask": 64, "description": owner
        })];
        assert!(!all_edges_installed(&actual, owner, &required));
        actual.push(serde_json::json!({
            "key": "F9", "modmask": 64, "description": owner, "release": true
        }));
        assert!(all_edges_installed(&actual, owner, &required));
        actual.push(serde_json::json!({
            "key": "f9", "modmask": 64, "description": "another-app"
        }));
        assert!(!all_edges_installed(&actual, owner, &required));
        assert!(unbind_script(&actual, owner).is_empty());
    }

    #[test]
    fn closing_removes_only_owned_bindings_in_one_script() {
        let bindings = serde_json::json!([
            {"key": "F8", "modmask": 5, "description": "suflyor-a"},
            {"key": "F8", "modmask": 5, "description": "suflyor-a", "release": true},
            {"key": "F9", "modmask": 0, "description": "suflyor-a"},
            {"key": "F9", "modmask": 0, "description": "someone-else"},
        ]);
        assert_eq!(
            unbind_script(bindings.as_array().unwrap(), "suflyor-a"),
            r#"hl.unbind("SHIFT + CTRL + F8");"#
        );
        assert_eq!(unbind_script(&[], "suflyor-a"), "");
    }

    #[test]
    fn reload_events_preserve_partial_frames_and_ignore_other_events() {
        let mut pending = b"windowtitle>>configreloaded\nconfigrelo".to_vec();
        assert!(!take_config_reload(&mut pending));
        assert_eq!(pending, b"configrelo");
        pending.extend_from_slice(b"aded>>\nworkspace>>2\nconfigreloaded>>\n");
        assert!(take_config_reload(&mut pending));
        assert!(pending.is_empty());
        assert!(!take_config_reload(&mut pending));
        pending.resize(8193, b'x');
        assert!(!take_config_reload(&mut pending));
        assert!(pending.is_empty());
    }
}

pub fn open(target: &std::ffi::OsStr) -> io::Result<()> {
    let mut child = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
