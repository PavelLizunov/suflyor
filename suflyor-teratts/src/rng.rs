//! Deterministic seeded noise for the sampler's initial latent.
//!
//! The reference uses `numpy.random.default_rng(seed).standard_normal`; exact
//! sequence parity is not required (the diffusion sampler denoises random
//! noise), only a stable, seedable Gaussian. SplitMix64 + Box–Muller keeps
//! this dep-free.

pub struct Rng {
    state: u64,
    spare: Option<f32>,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    /// Next standard-normal sample.
    pub fn next_normal_f32(&mut self) -> f32 {
        if let Some(spare) = self.spare.take() {
            return spare;
        }
        let mut u1 = self.next_f64();
        if u1 <= f64::EPSILON {
            u1 = f64::EPSILON;
        }
        let u2 = self.next_f64();
        let radius = (-2.0 * u1.ln()).sqrt();
        let theta = 2.0 * std::f64::consts::PI * u2;
        let spare = radius * theta.sin();
        self.spare = Some(spare as f32);
        (radius * theta.cos()) as f32
    }

    /// Fill `out` with standard-normal samples.
    pub fn fill_normal_f32(&mut self, out: &mut [f32]) {
        for slot in out.iter_mut() {
            *slot = self.next_normal_f32();
        }
    }
}
