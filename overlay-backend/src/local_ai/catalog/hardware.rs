use std::path::Path;

use super::super::{free_bytes_on_volume, run_capture};
use super::types::{CpuArch, GpuDevice, GpuVendor, HardwareProfile, Os, Version};

const MIB: u64 = 1_048_576;

impl HardwareProfile {
    /// Detect current host hardware off the UI thread. Any unavailable probe
    /// remains `None` rather than reporting a fake zero.
    #[must_use]
    pub fn detect(install_root: &Path) -> Self {
        let os = Os::current();
        let arch = CpuArch::current();
        let (ram_total, ram_available) = detect_system_memory_bytes();
        let disk_available = free_bytes_on_volume(install_root);
        let gpus = detect_gpus(os, ram_total, ram_available);
        Self {
            os,
            arch,
            gpus,
            ram_total,
            ram_available,
            disk_available,
        }
    }

    /// Highest NVIDIA driver-supported CUDA version across detected NVIDIA cards.
    #[must_use]
    pub fn max_nvidia_cuda(&self) -> Option<(u16, u16)> {
        self.gpus
            .iter()
            .filter(|gpu| gpu.vendor == GpuVendor::Nvidia)
            .filter_map(|gpu| gpu.cuda_max)
            .max()
    }
}

/// Detect the maximum CUDA version supported by the installed NVIDIA driver.
/// Returns `None` when no NVIDIA driver/tool responds (never guesses).
#[must_use]
pub fn detect_nvidia_driver_cuda_max() -> Option<(u16, u16)> {
    let out = run_capture("nvidia-smi", &[]).ok()?;
    if !out.status.success() {
        return None;
    }
    parse_nvidia_smi_cuda_version(&String::from_utf8_lossy(&out.stdout))
}

/// Parse `CUDA Version: 13.0` from standard `nvidia-smi` header output.
#[must_use]
pub fn parse_nvidia_smi_cuda_version(output: &str) -> Option<(u16, u16)> {
    let (_, after) = output
        .split_once("CUDA Version:")
        .or_else(|| output.split_once("CUDA UMD Version:"))?;
    let token = after.split_whitespace().next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts
        .next()
        .and_then(|s| {
            s.trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse::<u16>()
                .ok()
        })
        .unwrap_or(0);
    Some((major, minor))
}

/// Parse `compute_cap` like `12.0` -> `120`, `8.9` -> `89`, `12.1` -> `121`.
#[must_use]
pub fn parse_compute_cap(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("n/a") {
        return None;
    }
    if let Some((maj, min)) = trimmed.split_once('.') {
        let maj_v = maj.trim().parse::<u16>().ok()?;
        let min_v = min.trim().parse::<u16>().ok()?;
        return maj_v.checked_mul(10)?.checked_add(min_v);
    }
    trimmed.parse::<u16>().ok()
}

/// Parse CSV output from:
/// `nvidia-smi --query-gpu=index,uuid,memory.total,memory.free,compute_cap,driver_version,name --format=csv,noheader,nounits`
///
/// The GPU name is placed LAST so any embedded commas inside marketing names
/// do not shift numeric columns.
#[must_use]
pub fn parse_nvidia_smi_gpus(csv: &str, cuda_max: Option<(u16, u16)>) -> Vec<GpuDevice> {
    csv.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let mut cols = line.splitn(7, ',');
            let index = cols.next()?.trim();
            let uuid = cols.next()?.trim();
            let total_mib = cols.next()?.trim().parse::<u64>().ok();
            let free_mib = cols.next()?.trim().parse::<u64>().ok();
            let compute_cap = parse_compute_cap(cols.next()?.trim());
            let driver = Version::parse(cols.next()?.trim());
            let name = cols
                .next()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();

            let id = if !uuid.is_empty() && !uuid.eq_ignore_ascii_case("n/a") {
                format!("nvidia:{index}:{uuid}")
            } else {
                format!("nvidia:{index}")
            };

            Some(GpuDevice {
                id,
                vendor: GpuVendor::Nvidia,
                name: if name.is_empty() {
                    format!("NVIDIA GPU {index}")
                } else {
                    name
                },
                compute_cap,
                gfx_arch: None,
                driver,
                cuda_max,
                vram_total: total_mib.and_then(|m| m.checked_mul(MIB)),
                vram_available: free_mib.and_then(|m| m.checked_mul(MIB)),
                unified_memory: false,
            })
        })
        .collect()
}

/// Parse `/proc/meminfo` for `(MemTotal, MemAvailable)` in bytes.
#[must_use]
pub fn parse_linux_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .and_then(|kib| kib.checked_mul(1024));
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .and_then(|kib| kib.checked_mul(1024));
        }
    }
    (total, available)
}

/// Parse Windows CIM memory probe output (`"<TotalPhysicalMemoryBytes>,<FreePhysicalMemoryKiB>"`).
#[must_use]
pub fn parse_windows_memory_csv(text: &str) -> (Option<u64>, Option<u64>) {
    let trimmed = text.trim();
    let Some((total_s, free_kib_s)) = trimmed.split_once(',') else {
        return (trimmed.parse::<u64>().ok(), None);
    };
    let total = total_s.trim().parse::<u64>().ok();
    let available = free_kib_s
        .trim()
        .parse::<u64>()
        .ok()
        .and_then(|kib| kib.checked_mul(1024));
    (total, available)
}

/// Parse `system_profiler SPDisplaysDataType -json` on macOS.
/// Apple Silicon GPUs share unified memory with system RAM; we mark
/// `unified_memory = true` and expose `ram_total`/`ram_available` as the single
/// shared pool without double-counting it in eligibility checks.
#[must_use]
pub fn parse_macos_displays_json(
    json_text: &str,
    ram_total: Option<u64>,
    ram_available: Option<u64>,
) -> Vec<GpuDevice> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return Vec::new();
    };
    let Some(items) = val
        .get("SPDisplaysDataType")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let name = item
                .get("sppci_model")
                .or_else(|| item.get("_name"))
                .and_then(serde_json::Value::as_str)?
                .trim()
                .to_string();
            let lower = name.to_ascii_lowercase();
            let is_apple = lower.contains("apple")
                || item
                    .get("spdisplays_vendor")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|v| v.to_ascii_lowercase().contains("apple"));
            let vendor = if is_apple {
                GpuVendor::Apple
            } else if lower.contains("amd") || lower.contains("radeon") {
                GpuVendor::Amd
            } else if lower.contains("intel") {
                GpuVendor::Intel
            } else if lower.contains("nvidia") {
                GpuVendor::Nvidia
            } else {
                GpuVendor::Other
            };
            Some(GpuDevice {
                id: format!("macos:{idx}"),
                vendor,
                name,
                compute_cap: None,
                gfx_arch: None,
                driver: None,
                cuda_max: None,
                vram_total: if is_apple { ram_total } else { None },
                vram_available: if is_apple { ram_available } else { None },
                unified_memory: is_apple,
            })
        })
        .collect()
}

/// Classify non-NVIDIA GPU vendor from adapter name (used for Windows CIM and Linux fallback).
#[must_use]
pub fn classify_gpu_vendor(name: &str) -> GpuVendor {
    let lower = name.to_ascii_lowercase();
    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("quadro")
        || lower.contains("rtx")
        || lower.contains("tesla")
    {
        GpuVendor::Nvidia
    } else if lower.contains("amd") || lower.contains("radeon") || lower.contains("ati") {
        GpuVendor::Amd
    } else if lower.contains("intel") || lower.contains("arc") {
        GpuVendor::Intel
    } else if lower.contains("apple") {
        GpuVendor::Apple
    } else {
        GpuVendor::Other
    }
}

/// Parse Windows CIM `Win32_VideoController` lines (`Name|DriverVersion`).
/// Deliberately omits `AdapterRAM` because WMI caps it at 4 GiB (`u32::MAX`).
#[must_use]
pub fn parse_windows_cim_non_nvidia(text: &str) -> Vec<GpuDevice> {
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (name, driver_raw) = trimmed.split_once('|').unwrap_or((trimmed, ""));
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            let vendor = classify_gpu_vendor(name);
            if vendor == GpuVendor::Nvidia || vendor == GpuVendor::Other {
                return None;
            }
            Some(GpuDevice {
                id: format!("win-cim:{idx}"),
                vendor,
                name: name.to_string(),
                compute_cap: None,
                gfx_arch: None,
                driver: Version::parse(driver_raw),
                cuda_max: None,
                vram_total: None,
                vram_available: None,
                unified_memory: false,
            })
        })
        .collect()
}

fn detect_nvidia_gpus() -> Vec<GpuDevice> {
    let out = match run_capture(
        "nvidia-smi",
        &[
            "--query-gpu=index,uuid,memory.total,memory.free,compute_cap,driver_version,name",
            "--format=csv,noheader,nounits",
        ],
    ) {
        Ok(out) if out.status.success() => out,
        _ => return Vec::new(),
    };
    let cuda_max = detect_nvidia_driver_cuda_max();
    parse_nvidia_smi_gpus(&String::from_utf8_lossy(&out.stdout), cuda_max)
}

fn detect_gpus(os: Os, ram_total: Option<u64>, ram_available: Option<u64>) -> Vec<GpuDevice> {
    match os {
        Os::Windows | Os::Linux => {
            let gpus = detect_nvidia_gpus();
            #[cfg(any(windows, target_os = "linux"))]
            let mut gpus = gpus;
            #[cfg(target_os = "linux")]
            gpus.extend(detect_linux_sysfs_gpus());
            #[cfg(windows)]
            gpus.extend(detect_windows_non_nvidia_gpus());
            gpus
        }
        Os::MacOs => {
            #[cfg(target_os = "macos")]
            {
                if let Ok(out) = run_capture("system_profiler", &["SPDisplaysDataType", "-json"]) {
                    if out.status.success() {
                        return parse_macos_displays_json(
                            &String::from_utf8_lossy(&out.stdout),
                            ram_total,
                            ram_available,
                        );
                    }
                }
            }
            let _ = (ram_total, ram_available);
            Vec::new()
        }
        Os::Other => Vec::new(),
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_sysfs_gpus() -> Vec<GpuDevice> {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let vendor_hex = std::fs::read_to_string(dev.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let vendor = match vendor_hex.as_str() {
            "0x1002" => GpuVendor::Amd,
            "0x8086" => GpuVendor::Intel,
            _ => continue,
        };
        let vram_total = std::fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let vram_used = std::fs::read_to_string(dev.join("mem_info_vram_used"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let vram_available = match (vram_total, vram_used) {
            (Some(total), Some(used)) => Some(total.saturating_sub(used)),
            _ => None,
        };
        let label = match vendor {
            GpuVendor::Amd => format!("AMD GPU ({name})"),
            GpuVendor::Intel => format!("Intel GPU ({name})"),
            _ => name.clone(),
        };
        gpus.push(GpuDevice {
            id: format!("linux-drm:{name}"),
            vendor,
            name: label,
            compute_cap: None,
            gfx_arch: None,
            driver: None,
            cuda_max: None,
            vram_total,
            vram_available,
            unified_memory: false,
        });
    }
    gpus
}

#[cfg(windows)]
fn detect_windows_non_nvidia_gpus() -> Vec<GpuDevice> {
    let out = match run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_VideoController | ForEach-Object { \"$($_.Name)|$($_.DriverVersion)\" }",
        ],
    ) {
        Ok(o) if o.status.success() => o,
        _ => return Vec::new(),
    };
    parse_windows_cim_non_nvidia(&String::from_utf8_lossy(&out.stdout))
}

fn detect_system_memory_bytes() -> (Option<u64>, Option<u64>) {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .map(|text| parse_linux_meminfo(&text))
            .unwrap_or((None, None))
    }
    #[cfg(windows)]
    {
        let out = run_capture(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$cs=Get-CimInstance Win32_ComputerSystem; $os=Get-CimInstance Win32_OperatingSystem; \"$($cs.TotalPhysicalMemory),$($os.FreePhysicalMemory)\"",
            ],
        );
        match out {
            Ok(o) if o.status.success() => {
                parse_windows_memory_csv(&String::from_utf8_lossy(&o.stdout))
            }
            _ => (None, None),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let total = run_capture("sysctl", &["-n", "hw.memsize"])
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<u64>()
                    .ok()
            });
        (total, None)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        (None, None)
    }
}
