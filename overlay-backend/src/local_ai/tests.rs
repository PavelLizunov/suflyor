//! Unit tests for `local_ai.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

fn local_result(quality: bool, vision: bool) -> LocalAiResult {
    LocalAiResult {
        ai_local_model: if quality {
            GEMMA26_FILE.to_string()
        } else {
            GEMMA_FILE.to_string()
        },
        ai_local_quality: quality,
        ai_local_vision: vision,
        hardware_profile: if quality {
            HardwareModelProfile::Primary26Vram8
        } else {
            HardwareModelProfile::Fallback12B
        },
        stt_gigaam_dir: "C:\\root\\gigaam-v3".to_string(),
        on_gpu: true,
        cuda_version: Some("13.3".to_string()),
        servers: Vec::new(),
    }
}

#[test]
fn pinned_presence_rejects_same_size_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.gguf");
    const PRIMARY_SHA: &str = "986a1b7135f4986150aa5fa0028feeaa66cdaf3ed6a00a355dd86e042f7fb494";
    std::fs::write(&path, b"primary").unwrap();
    assert!(pinned_file_matches(&path, 7, PRIMARY_SHA));
    std::fs::write(&path, b"corrupt").unwrap();
    assert_eq!(file_len(&path), 7, "fixture must keep the same byte length");
    assert!(!pinned_file_matches(&path, 7, PRIMARY_SHA));
}

#[test]
fn managed_endpoint_accepts_ipv4_hostname_and_ipv6_loopback_only() {
    for endpoint in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:8080/v1/",
        "http://[::1]:8080/v1",
    ] {
        assert!(is_managed_llama_endpoint(endpoint), "{endpoint}");
    }
    for endpoint in [
        "https://localhost:8080/v1",
        "http://127.0.0.1:11434/v1",
        "http://10.0.0.8:8080/v1",
        "http://[::2]:8080/v1",
    ] {
        assert!(!is_managed_llama_endpoint(endpoint), "{endpoint}");
    }
}

fn native_engine_fixture_names() -> (&'static str, &'static str) {
    if cfg!(target_os = "linux") {
        ("llama-server", "libggml.so.0")
    } else {
        ("llama-server.exe", "ggml.dll")
    }
}

/// The binary swap backs up every overwritten live file and copies new ones
/// in, and `.gguf` models (absent from staging) are never touched.
#[test]
fn swap_backs_up_and_overwrites_keeping_models() {
    let (server, library) = native_engine_fixture_names();
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("llama.cpp");
    let staging = tmp.path().join("staging");
    let backup = tmp.path().join("backup");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    // Live: old engine + a precious model.
    std::fs::write(live.join(server), b"OLD-EXE").unwrap();
    std::fs::write(live.join(library), b"OLD-DLL").unwrap();
    std::fs::write(live.join("gemma.gguf"), b"MODEL").unwrap();
    // Staging: new engine binaries only (no model).
    std::fs::write(staging.join(server), b"NEW-EXE").unwrap();
    std::fs::write(staging.join(library), b"NEW-DLL").unwrap();

    swap_engine_binaries(&staging, &live, &backup).unwrap();

    // New binaries are in place.
    assert_eq!(std::fs::read(live.join(server)).unwrap(), b"NEW-EXE");
    assert_eq!(std::fs::read(live.join(library)).unwrap(), b"NEW-DLL");
    // The model is untouched.
    assert_eq!(std::fs::read(live.join("gemma.gguf")).unwrap(), b"MODEL");
    // The old binaries are backed up; the model was not (never overwritten).
    assert_eq!(std::fs::read(backup.join(server)).unwrap(), b"OLD-EXE");
    assert_eq!(std::fs::read(backup.join(library)).unwrap(), b"OLD-DLL");
    assert!(!backup.join("gemma.gguf").exists());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_macos_metal() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::Other).unwrap();
    assert_eq!(pick.version.as_deref(), Some("Metal"));
    assert!(pick.build_url.contains("-bin-macos-"));
    assert!(pick.cudart_url.is_none());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_linux_cpu_and_whisper() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::None).unwrap();
    assert!(pick.build_url.contains("-bin-ubuntu-"));
    assert!(pick.build_url.ends_with("-x64.tar.gz"));
    assert!(pick.cudart_url.is_none());
    let whisper = github_assets(WHISPER_REPO).unwrap();
    assert!(pick_whisper(&whisper, true)
        .unwrap()
        .0
        .ends_with("whisper-bin-ubuntu-x64.tar.gz"));
}

#[cfg(windows)]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_is_blackwell_capable() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::Nvidia).unwrap();
    let v = pick.version.expect("a CUDA build should exist");
    let mut it = v.split('.');
    let maj: u32 = it.next().unwrap().parse().unwrap();
    let min: u32 = it.next().unwrap().parse().unwrap();
    // Blackwell (RTX 50xx) needs CUDA >= 12.8; the newest pick must satisfy it.
    assert!(
        maj > 12 || (maj == 12 && min >= 8),
        "picked CUDA {v} is too old for Blackwell"
    );
    assert!(
        pick.cudart_url.is_some(),
        "a matching cudart must be picked"
    );
    // whisper picker against the live release too: GPU path must land on a
    // cuBLAS build (Blackwell-capable via PTX JIT), CPU path on the plain build.
    let wassets = github_assets(WHISPER_REPO).unwrap();
    assert!(pick_whisper(&wassets, false).unwrap().0.contains("cuda"));
    assert!(pick_whisper(&wassets, true)
        .unwrap()
        .0
        .ends_with("whisper-bin-x64.zip"));
}

#[cfg(windows)]
#[test]
fn path_is_under_root_rejects_sibling_prefix() {
    let root = "c:\\users\\me\\suflyor-local-ai";
    assert!(path_is_under_root(
        "C:\\Users\\Me\\suflyor-local-ai\\llama.cpp\\llama-server.exe",
        root
    ));
    assert!(path_is_under_root("C:\\Users\\Me\\suflyor-local-ai", root));
    assert!(!path_is_under_root(
        "C:\\Users\\Me\\suflyor-local-ai-old\\llama-server.exe",
        root
    ));
    assert!(!path_is_under_root("", root));
}

#[test]
fn apply_result_sets_local_and_keeps_secrets() {
    let mut cfg = crate::config::Config {
        groq_api_key: "gsk_secret".to_string(),
        ai_bearer: "bridge_secret".to_string(),
        ai_local_prep_model: "stale-prep-model".to_string(),
        ai_local_quality: true,
        // a prior cloud setting — apply_result switches F8 to local on a
        // local install (vision rides the same local server).
        vision_provider: "cloud".to_string(),
        ..Default::default()
    };
    let res = local_result(false, true);
    apply_result(&mut cfg, &res);
    assert_eq!(cfg.ai_provider, "local");
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
    assert!(!cfg.ai_local_quality);
    assert!(cfg.ai_local_prep_model.is_empty());
    assert_eq!(cfg.stt_provider, "whisper");
    assert_eq!(cfg.stt_whisper_url, WHISPER_BASE_URL);
    assert_eq!(cfg.stt_gigaam_dir, "C:\\root\\gigaam-v3");
    // secrets preserved
    assert_eq!(cfg.groq_api_key, "gsk_secret");
    assert_eq!(cfg.ai_bearer, "bridge_secret");
    // installer enables fully-local F8 vision (Gemma 4 + mmproj on the same
    // local server).
    assert!(cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "same");
}

// P1-1: zip-slip guard for the engine extractor — only entries that stay inside
// the extraction dir are allowed.
#[test]
fn archive_entry_safety_rejects_zip_slip() {
    // safe relative entries
    assert!(archive_entry_is_safe("build/llama-server.exe"));
    assert!(archive_entry_is_safe("ggml.dll"));
    assert!(archive_entry_is_safe("a/b/c.dll"));
    assert!(archive_entry_is_safe("")); // tar -tf trailing blank line
    assert!(archive_entry_is_safe(".gitignore"));
    assert!(archive_entry_is_safe("foo.bar.txt"));
    assert!(archive_entry_is_safe("a/b..c/d"));
    // escapes — all rejected
    assert!(!archive_entry_is_safe("../escape.txt"));
    assert!(!archive_entry_is_safe("a/../../escape"));
    assert!(!archive_entry_is_safe("..\\escape")); // backslash-normalised
    assert!(!archive_entry_is_safe("/etc/passwd")); // posix-absolute
    assert!(!archive_entry_is_safe("C:/escape.txt")); // drive
    assert!(!archive_entry_is_safe("C:\\escape.txt"));
    assert!(!archive_entry_is_safe("\\\\server\\share\\x")); // UNC

    // Windows trailing-space coercion & traversal aliases:
    assert!(!archive_entry_is_safe(".. /x"));
    assert!(!archive_entry_is_safe("a/..  /b"));
    assert!(!archive_entry_is_safe("a/.. ./b"));
    assert!(!archive_entry_is_safe("a/.../b"));
    assert!(!archive_entry_is_safe("a/..../b"));
    assert!(!archive_entry_is_safe("a/. ./b"));
    // A bare "." current-dir component is harmless and must stay allowed
    // (tar may emit "./"-prefixed entries).
    assert!(archive_entry_is_safe("./build/x.dll"));
}

// ---- v0.35.2: all built-in profiles remain selectable on ANY hardware -------

/// Every bundled model button must pull EXACTLY the clicked model from an
/// immutable Hugging Face revision — never /main, never hardware-redirected —
/// and verify it against a full LFS SHA-256. Pure metadata assertions (no
/// download), so they run anywhere.
#[test]
fn model_specs_pin_immutable_revisions_with_full_sha() {
    for model in [
        ManagedModel::Legacy4B,
        ManagedModel::Fallback12B,
        ManagedModel::Primary26B,
    ] {
        let spec = model.spec();
        assert_eq!(spec.file, model.file_name(), "spec file matches the model");
        assert!(spec.size > 0, "{}: size pinned", spec.label);
        // Immutable revision, never the moving /main branch.
        assert!(
            spec.url.starts_with("https://huggingface.co/"),
            "{}: HF origin",
            spec.label
        );
        assert!(
            spec.url.contains("/resolve/"),
            "{}: pinned resolve",
            spec.label
        );
        assert!(
            !spec.url.contains("/resolve/main/"),
            "{}: must never resolve /main",
            spec.label
        );
        let resolve_ref = spec
            .url
            .split("/resolve/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default();
        assert!(
            resolve_ref.len() >= 7 && resolve_ref.chars().all(|c| c.is_ascii_hexdigit()),
            "{}: resolve ref {resolve_ref:?} is a commit hash, not a branch",
            spec.label
        );
        assert!(
            spec.url.ends_with(&format!("/{}", spec.file)),
            "{}: url downloads the exact model file",
            spec.label
        );
        // Full 64-char LFS object hash.
        assert_eq!(spec.sha256.len(), 64, "{}: sha256 length", spec.label);
        assert!(
            spec.sha256.chars().all(|c| c.is_ascii_hexdigit()),
            "{}: sha256 is hex",
            spec.label
        );
    }
}

#[test]
fn test_linux_tar_verbose_listing_validation() {
    let valid_listing = "\
-rwxr-xr-x 0/0 12345 2024-01-01 00:00 llama-server
-rw-r--r-- 0/0  5432 2024-01-01 00:00 libllama.so.0.0.1
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so.0 -> libllama.so.0.0.1
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so -> libllama.so.0
";
    assert!(validate_tar_links(valid_listing).is_ok());

    let invalid_symlink_listing = "\
-rwxr-xr-x 0/0 12345 2024-01-01 00:00 llama-server
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so -> ../../etc/shadow
";
    assert!(validate_tar_links(invalid_symlink_listing).is_err());

    let unparseable_link = "\
lrwxrwxrwx 0/0     0 2024-01-01 00:00 mysterious-link-entry
";
    assert!(validate_tar_links(unparseable_link).is_err());
}
