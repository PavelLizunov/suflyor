use std::cmp::Ordering;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Supported local inference engines and external local gateways.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineId {
    Basalt,
    Strata,
    PolyStrata,
    Maya,
    LlamaCpp,
    Mlx,
    Plinth,
}

impl EngineId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Basalt => "basalt",
            Self::Strata => "strata",
            Self::PolyStrata => "poly_strata",
            Self::Maya => "maya",
            Self::LlamaCpp => "llama_cpp",
            Self::Mlx => "mlx",
            Self::Plinth => "plinth",
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Basalt => "Basalt",
            Self::Strata => "Strata",
            Self::PolyStrata => "PolyStrata",
            Self::Maya => "Project Maya",
            Self::LlamaCpp => "llama.cpp",
            Self::Mlx => "MLX",
            Self::Plinth => "Plinth",
        }
    }

    /// Lower rank means higher preference when two recipes tie on eligibility and fit.
    #[must_use]
    pub const fn priority_rank(self) -> u8 {
        match self {
            Self::Basalt => 0,
            Self::Strata => 1,
            Self::PolyStrata => 2,
            Self::Mlx => 3,
            Self::LlamaCpp => 4,
            Self::Plinth => 5,
            Self::Maya => 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMode {
    PrebuiltArchive,
    ManagedSetup,
    ExternalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Os {
    Windows,
    Linux,
    MacOs,
    Other,
}

impl Os {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuArch {
    X86_64,
    Aarch64,
    Other,
}

impl CpuArch {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_arch = "x86_64") {
            Self::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Cuda,
    Hip,
    Sycl,
    Vulkan,
    Metal,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    BasaltPack,
    StrataNative,
    PolyStrataPack,
    Gguf,
    Mlx,
    MayaManaged,
    OpenAiRemote,
}

/// Numeric dotted version (e.g. `580.65`, `13.0.2`), compared component-by-component.
#[derive(Debug, Clone, Eq)]
pub struct Version {
    raw: String,
    parts: Vec<u32>,
}

impl Version {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parts: Vec<u32> = trimmed
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<u32>().ok())
            .take(4)
            .collect();
        if parts.is_empty() {
            return None;
        }
        Some(Self {
            raw: trimmed.to_string(),
            parts,
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    #[must_use]
    pub fn parts(&self) -> &[u32] {
        &self.parts
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let max_len = self.parts.len().max(other.parts.len());
        for i in 0..max_len {
            let left = self.parts.get(i).copied().unwrap_or(0);
            let right = other.parts.get(i).copied().unwrap_or(0);
            match left.cmp(&right) {
                Ordering::Equal => continue,
                ord => return ord,
            }
        }
        Ordering::Equal
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid version string: {raw}")))
    }
}

/// Hardware snapshot used for structural compatibility checks and resource estimates.
/// All memory and disk quantities are in bytes; unknown values stay `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub os: Os,
    pub arch: CpuArch,
    pub gpus: Vec<GpuDevice>,
    pub ram_total: Option<u64>,
    pub ram_available: Option<u64>,
    pub disk_available: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDevice {
    pub id: String,
    pub vendor: GpuVendor,
    pub name: String,
    /// NVIDIA compute capability multiplied by 10 (e.g. `12.0` -> `120`, `8.9` -> `89`).
    pub compute_cap: Option<u16>,
    /// AMD gfx architecture string (e.g. `gfx1201`), when known.
    pub gfx_arch: Option<String>,
    pub driver: Option<Version>,
    /// Maximum CUDA version supported by the driver (`(major, minor)`).
    pub cuda_max: Option<(u16, u16)>,
    pub vram_total: Option<u64>,
    pub vram_available: Option<u64>,
    pub unified_memory: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    FastLive,
    Balanced,
    Quality,
    Vision,
    LowMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeStatus {
    Preview,
    Verified,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    #[must_use]
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ThinkingPolicy {
    ForceOff,
    AllowShort { effort: Effort },
    EngineDefault,
    FollowUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestMode {
    FastLive,
    Deep,
    Structured,
    Probe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingOverride {
    Auto,
    Off,
    On,
}

/// Wire controls understood by an engine's OpenAI-compatible HTTP endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingWireSupport {
    #[serde(default)]
    pub chat_template_enable_thinking: bool,
    #[serde(default)]
    pub reasoning_effort: bool,
    #[serde(default)]
    pub reasoning_budget_tokens: bool,
    #[serde(default)]
    pub inkling_budget_one_close: bool,
}

impl Default for ThinkingWireSupport {
    fn default() -> Self {
        Self::llama_cpp()
    }
}

impl ThinkingWireSupport {
    #[must_use]
    pub const fn llama_cpp() -> Self {
        Self {
            chat_template_enable_thinking: true,
            reasoning_effort: false,
            reasoning_budget_tokens: false,
            inkling_budget_one_close: false,
        }
    }

    #[must_use]
    pub const fn basalt() -> Self {
        Self {
            chat_template_enable_thinking: true,
            reasoning_effort: true,
            reasoning_budget_tokens: false,
            inkling_budget_one_close: false,
        }
    }

    #[must_use]
    pub const fn strata(inkling: bool) -> Self {
        Self {
            chat_template_enable_thinking: true,
            reasoning_effort: true,
            reasoning_budget_tokens: inkling,
            inkling_budget_one_close: inkling,
        }
    }

    #[must_use]
    pub const fn polystrata() -> Self {
        Self {
            chat_template_enable_thinking: true,
            reasoning_effort: true,
            reasoning_budget_tokens: false,
            inkling_budget_one_close: false,
        }
    }

    #[must_use]
    pub const fn generic_openai() -> Self {
        Self {
            chat_template_enable_thinking: true,
            reasoning_effort: true,
            reasoning_budget_tokens: false,
            inkling_budget_one_close: false,
        }
    }
}

/// Snapshot of local reasoning policy carried on `AiEndpoint` so request builders
/// do not guess model semantics from free-form strings or global flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRequestPolicy {
    pub recipe_id: Option<String>,
    pub engine: Option<EngineId>,
    pub fast: ThinkingPolicy,
    pub deep: ThinkingPolicy,
    pub override_mode: Option<ThinkingOverride>,
    pub legacy_local_thinking: bool,
    pub wire: ThinkingWireSupport,
    pub short_reasoning_budget_tokens: Option<u32>,
    pub is_guided_inkling: bool,
    /// True when the user explicitly attached this endpoint as an external
    /// server (never owned or stopped by Suflyor, and never blocked by deep
    /// lock even when sharing :8080/:8090/:8091/:8092).
    pub is_external: bool,
}

impl LocalRequestPolicy {
    /// Policy matching legacy configs that have no catalog recipe or override set.
    #[must_use]
    pub const fn legacy(local_thinking: bool) -> Self {
        Self {
            recipe_id: None,
            engine: None,
            fast: ThinkingPolicy::ForceOff,
            deep: ThinkingPolicy::FollowUser,
            override_mode: None,
            legacy_local_thinking: local_thinking,
            wire: ThinkingWireSupport::llama_cpp(),
            short_reasoning_budget_tokens: None,
            is_guided_inkling: false,
            is_external: false,
        }
    }

    /// Policy for an explicitly external OpenAI-compatible local server.
    #[must_use]
    pub const fn external(local_thinking: bool) -> Self {
        let mut policy = Self::legacy(local_thinking);
        policy.is_external = true;
        policy
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub moe_offload: bool,
    /// True when the recipe explicitly supports Basalt's `--ple-io ram` spillover flag.
    #[serde(default)]
    pub supports_ple_io_ram: bool,
    #[serde(default)]
    pub thinking_wire: ThinkingWireSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceHints {
    #[serde(default)]
    pub min_vram_bytes: Option<u64>,
    #[serde(default)]
    pub recommended_vram_bytes: Option<u64>,
    /// Separate VRAM recommendation when running on AMD HIP (e.g. Strata SQ-15 17 GiB).
    #[serde(default)]
    pub hip_recommended_vram_bytes: Option<u64>,
    #[serde(default)]
    pub min_ram_bytes: Option<u64>,
    #[serde(default)]
    pub recommended_ram_bytes: Option<u64>,
    #[serde(default)]
    pub disk_bytes: u64,
    #[serde(default)]
    pub min_compute_cap: Option<u16>,
    /// Explicit NVIDIA compute capabilities when an engine supports only specific
    /// architectures (e.g. Basalt v0.8.0: `[120, 121]`).
    #[serde(default)]
    pub allowed_compute_caps: Vec<u16>,
    #[serde(default)]
    pub min_driver: Option<Version>,
    #[serde(default)]
    pub min_cuda: Option<(u16, u16)>,
    #[serde(default)]
    pub supported_os: Vec<Os>,
    #[serde(default)]
    pub supported_arch: Vec<CpuArch>,
    #[serde(default)]
    pub supported_backends: Vec<Backend>,
    #[serde(default)]
    pub required_external_deps: Vec<String>,
    #[serde(default)]
    pub pins_most_ram: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDescriptor {
    pub id: EngineId,
    pub name: String,
    pub summary: String,
    pub install_mode: InstallMode,
    pub license: String,
    pub homepage: String,
    #[serde(default)]
    pub default_port: Option<u16>,
    #[serde(default)]
    pub supported_os: Vec<Os>,
    #[serde(default)]
    pub supported_backends: Vec<Backend>,
    #[serde(default)]
    pub supports_managed_install: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub name: String,
    pub url: String,
    pub bytes: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnginePackage {
    pub id: String,
    pub engine: EngineId,
    pub version: String,
    pub os: Os,
    pub arch: CpuArch,
    pub backend: Backend,
    #[serde(default)]
    pub archs: Vec<String>,
    #[serde(default)]
    pub min_driver: Option<Version>,
    #[serde(default)]
    pub min_cuda: Option<(u16, u16)>,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRecipe {
    pub id: String,
    pub title: String,
    pub family: String,
    pub engine: EngineId,
    pub model_id: String,
    pub format: ModelFormat,
    pub license: String,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    pub capabilities: Capabilities,
    pub requirements: ResourceHints,
    pub fast: ThinkingPolicy,
    pub deep: ThinkingPolicy,
    #[serde(default)]
    pub short_reasoning_budget_tokens: Option<u32>,
    pub status: RecipeStatus,
    #[serde(default)]
    pub goals: Vec<Goal>,
    #[serde(default)]
    pub notes: String,
}

impl ModelRecipe {
    #[must_use]
    pub fn download_bytes(&self) -> u64 {
        let artifact_sum: u64 = self
            .artifacts
            .iter()
            .fold(0u64, |acc, a| acc.saturating_add(a.bytes));
        if artifact_sum > 0 {
            artifact_sum
        } else {
            self.requirements.disk_bytes
        }
    }

    #[must_use]
    pub fn is_auto_installable(&self, engine: &EngineDescriptor) -> bool {
        self.status == RecipeStatus::Verified
            && engine.install_mode != InstallMode::ExternalOnly
            && engine.supports_managed_install
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogManifest {
    pub schema: u32,
    pub revision: u64,
    pub generated_at: String,
    pub engines: Vec<EngineDescriptor>,
    #[serde(default)]
    pub packages: Vec<EnginePackage>,
    pub recipes: Vec<ModelRecipe>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogSource {
    Embedded,
    Cached { path: PathBuf },
    Refreshed { revision: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockReason {
    UnsupportedOs {
        os: Os,
    },
    UnsupportedArch {
        arch: CpuArch,
    },
    UnsupportedFormat {
        format: ModelFormat,
    },
    NoCompatibleGpu,
    GpuArchUnsupported {
        required: String,
        found: String,
    },
    DriverTooOld {
        required: Version,
        found: Version,
    },
    CudaTooOld {
        required: (u16, u16),
        found: (u16, u16),
    },
    MissingDependency {
        name: String,
    },
    ExternalEngineOnly,
    InsufficientDisk {
        required: u64,
        available: u64,
    },
    RecipeNotAutoInstallable {
        status: RecipeStatus,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Warning {
    UnknownHardwareFact { field: String },
    LowFreeVram { required: u64, available: u64 },
    LowFreeRam { required: u64, available: u64 },
    GpuBusy { free: u64, total: u64 },
    RuntimeDependencyRequired { name: String },
    HighRamUsage,
    PreviewRecipe,
    UnverifiedLocalSpeed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitGrade {
    Comfortable,
    Tight,
    Unknown,
    Unlikely,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Measured,
    Estimated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FitEstimate {
    pub grade: FitGrade,
    pub vram_required: Option<u64>,
    pub ram_required: Option<u64>,
    pub disk_required: Option<u64>,
    pub confidence: Confidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEligibility {
    pub blockers: Vec<BlockReason>,
    pub warnings: Vec<Warning>,
    pub fit: FitEstimate,
    pub selected_gpu: Option<String>,
    pub selected_backend: Option<Backend>,
    /// True when a mandatory hardware requirement could not be verified (stays
    /// manually selectable with warnings, excluded from automatic top picks).
    pub has_unverified_requirement: bool,
}

impl RunEligibility {
    #[must_use]
    pub fn is_runnable(&self) -> bool {
        self.blockers.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recommendation {
    pub recipe_id: String,
    pub engine: EngineId,
    pub title: String,
    pub eligibility: RunEligibility,
    pub auto_recommendable: bool,
    pub auto_installable: bool,
    pub installed: bool,
    pub download_bytes: u64,
    pub reason: String,
}
