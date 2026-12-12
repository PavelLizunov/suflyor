use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelTier {
    #[serde(rename = "0.8b")]
    Small,
    #[serde(rename = "2b")]
    Large,
}

pub struct ModelSpec {
    pub tier: ModelTier,
    pub source_file: &'static str,
    pub patched_file: &'static str,
    pub source_url: &'static str,
    pub source_size: u64,
    pub source_sha256: &'static str,
    pub patched_size: u64,
    pub patched_sha256: &'static str,
}

pub const SMALL_MODEL: ModelSpec = ModelSpec {
    tier: ModelTier::Small,
    source_file: "T-Decision-1-0.8B-Q4_K_M.gguf",
    patched_file: "T-Decision-1-0.8B-Q4_K_M-systemone.gguf",
    source_url: "https://huggingface.co/t-tech/T-Decision-1-0.8B-GGUF/resolve/03bbed48a65b0df9afcba4e767935ca888fa46e3/T-Decision-1-0.8B-Q4_K_M.gguf",
    source_size: 977_704_832,
    source_sha256: "728c15b52446c314fa93dd1af28d94ad6aefd163499afaf0749be8d7111f0e49",
    patched_size: 977_705_408,
    patched_sha256: "b9314ad4d5676fb0c0795d31c8956f9ff79e4656f5962b53fe8ce457c86cb084",
};

pub const LARGE_MODEL: ModelSpec = ModelSpec {
    tier: ModelTier::Large,
    source_file: "T-Decision-1-2B-Q6_K.gguf",
    patched_file: "T-Decision-1-2B-Q6_K-systemone.gguf",
    source_url: "https://huggingface.co/t-tech/T-Decision-1-2B-GGUF/resolve/3f0d7bbb2836f22b559af575e4f055f430afb2e2/T-Decision-1-2B-Q6_K.gguf",
    source_size: 2_573_507_456,
    source_sha256: "f094d96e5e9ac71f8c6caa53917d778999a506b32c9b29ed283a479f20c9181e",
    patched_size: 2_573_508_032,
    patched_sha256: "845c0917a611227e79b1555d6c3c18b8d8b56888a313a488401dbda74e2deeb3",
};

impl ModelTier {
    pub fn from_setting(value: &str) -> Option<Self> {
        match value {
            "0.8b" => Some(Self::Small),
            "2b" => Some(Self::Large),
            _ => None,
        }
    }

    pub fn spec(self) -> &'static ModelSpec {
        match self {
            Self::Small => &SMALL_MODEL,
            Self::Large => &LARGE_MODEL,
        }
    }
}
