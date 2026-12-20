use super::types::{
    Backend, BlockReason, Confidence, EngineDescriptor, EnginePackage, FitEstimate, FitGrade,
    GpuDevice, GpuVendor, HardwareProfile, InstallMode, ModelRecipe, RecipeStatus, RunEligibility,
    Version, Warning,
};

/// Check whether a CUDA architecture specification (`sm_120`, `sm_89`, `compute_120`)
/// covers a device's numeric compute capability (`120`, `121`, `89`).
#[must_use]
pub fn cuda_arch_covers(arch: &str, card_compute_cap: u16) -> bool {
    if let Some(number) = arch.strip_prefix("sm_").and_then(|s| s.parse::<u16>().ok()) {
        return number / 10 == card_compute_cap / 10 && number % 10 <= card_compute_cap % 10;
    }
    arch.strip_prefix("compute_")
        .and_then(|s| s.parse::<u16>().ok())
        .is_some_and(|number| card_compute_cap >= number)
}

fn format_cap(cap: u16) -> String {
    format!("sm_{cap}")
}

fn format_allowed_caps(caps: &[u16]) -> String {
    caps.iter()
        .map(|c| format_cap(*c))
        .collect::<Vec<_>>()
        .join("/")
}

#[derive(Debug)]
struct GpuEvaluation<'a> {
    gpu: &'a GpuDevice,
    backend: Backend,
    blockers: Vec<BlockReason>,
    warnings: Vec<Warning>,
    has_unverified: bool,
}

fn backend_for_gpu(vendor: GpuVendor, allowed: &[Backend]) -> Option<Backend> {
    let preferred = match vendor {
        GpuVendor::Nvidia => &[Backend::Cuda, Backend::Vulkan][..],
        GpuVendor::Amd => &[Backend::Hip, Backend::Vulkan][..],
        GpuVendor::Intel => &[Backend::Sycl, Backend::Vulkan][..],
        GpuVendor::Apple => &[Backend::Metal][..],
        GpuVendor::Other => &[Backend::Vulkan][..],
    };
    preferred.iter().copied().find(|b| allowed.contains(b))
}

fn evaluate_gpu_candidate<'a>(
    gpu: &'a GpuDevice,
    backend: Backend,
    recipe: &ModelRecipe,
    matching_pkg: Option<&EnginePackage>,
) -> GpuEvaluation<'a> {
    let req = &recipe.requirements;
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let mut has_unverified = false;

    if backend == Backend::Cuda {
        // Simultaneously enforce BOTH package arch targets AND recipe compute_cap
        // bounds so neither a looser package nor a looser recipe can slip through.
        let mut unknown_cap_recorded = false;
        let mut record_unknown_cap = |unverified: &mut bool, warns: &mut Vec<Warning>| {
            if !unknown_cap_recorded {
                unknown_cap_recorded = true;
                *unverified = true;
                warns.push(Warning::UnknownHardwareFact {
                    field: "gpu_compute_cap".into(),
                });
            }
        };
        if let Some(pkg) = matching_pkg.filter(|p| !p.archs.is_empty()) {
            match gpu.compute_cap {
                Some(cap) => {
                    if !pkg.archs.iter().any(|a| cuda_arch_covers(a, cap)) {
                        blockers.push(BlockReason::GpuArchUnsupported {
                            required: pkg.archs.join("/"),
                            found: format_cap(cap),
                        });
                    }
                }
                None => record_unknown_cap(&mut has_unverified, &mut warnings),
            }
        }
        if !req.allowed_compute_caps.is_empty() {
            match gpu.compute_cap {
                Some(cap) => {
                    if !req.allowed_compute_caps.contains(&cap) {
                        let reason = BlockReason::GpuArchUnsupported {
                            required: format_allowed_caps(&req.allowed_compute_caps),
                            found: format_cap(cap),
                        };
                        if !blockers.contains(&reason) {
                            blockers.push(reason);
                        }
                    }
                }
                None => record_unknown_cap(&mut has_unverified, &mut warnings),
            }
        }
        if let Some(min_cap) = req.min_compute_cap {
            match gpu.compute_cap {
                Some(cap) if cap < min_cap => {
                    let reason = BlockReason::GpuArchUnsupported {
                        required: format!("{}+", format_cap(min_cap)),
                        found: format_cap(cap),
                    };
                    if !blockers.contains(&reason) {
                        blockers.push(reason);
                    }
                }
                Some(_) => {}
                None => record_unknown_cap(&mut has_unverified, &mut warnings),
            }
        }

        let effective_min_driver: Option<&Version> = match (
            req.min_driver.as_ref(),
            matching_pkg.and_then(|p| p.min_driver.as_ref()),
        ) {
            (Some(a), Some(b)) => Some(if a >= b { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(min_driver) = effective_min_driver {
            match &gpu.driver {
                Some(found) if found < min_driver => {
                    blockers.push(BlockReason::DriverTooOld {
                        required: min_driver.clone(),
                        found: found.clone(),
                    });
                }
                Some(_) => {}
                None => {
                    has_unverified = true;
                    warnings.push(Warning::UnknownHardwareFact {
                        field: "nvidia_driver".into(),
                    });
                }
            }
        }

        let effective_min_cuda = match (req.min_cuda, matching_pkg.and_then(|p| p.min_cuda)) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(min_cuda) = effective_min_cuda {
            match gpu.cuda_max {
                Some(found) if found < min_cuda => {
                    blockers.push(BlockReason::CudaTooOld {
                        required: min_cuda,
                        found,
                    });
                }
                Some(_) => {}
                None => {
                    has_unverified = true;
                    warnings.push(Warning::UnknownHardwareFact {
                        field: "cuda_driver_version".into(),
                    });
                }
            }
        }
    } else if backend == Backend::Hip {
        if let Some(pkg) = matching_pkg.filter(|p| !p.archs.is_empty()) {
            match gpu
                .gfx_arch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(found_gfx) => {
                    if !pkg.archs.iter().any(|a| a.eq_ignore_ascii_case(found_gfx)) {
                        blockers.push(BlockReason::GpuArchUnsupported {
                            required: pkg.archs.join("/"),
                            found: found_gfx.to_string(),
                        });
                    }
                }
                None => {
                    has_unverified = true;
                    warnings.push(Warning::UnknownHardwareFact {
                        field: "amd_gfx_arch".into(),
                    });
                }
            }
        }
    } else if backend == Backend::Metal && gpu.vendor != GpuVendor::Apple {
        blockers.push(BlockReason::NoCompatibleGpu);
    }

    GpuEvaluation {
        gpu,
        backend,
        blockers,
        warnings,
        has_unverified,
    }
}

/// Evaluate structural compatibility and advisory memory/disk fit for a recipe.
#[must_use]
pub fn evaluate_recipe(
    recipe: &ModelRecipe,
    engine: &EngineDescriptor,
    hw: &HardwareProfile,
    for_install: bool,
) -> RunEligibility {
    evaluate_recipe_with_packages(recipe, engine, &[], hw, for_install)
}

/// Evaluate structural compatibility and advisory memory/disk fit for a recipe,
/// tightening CUDA/driver/arch checks with any matching target `EnginePackage`.
#[must_use]
pub fn evaluate_recipe_with_packages(
    recipe: &ModelRecipe,
    engine: &EngineDescriptor,
    packages: &[EnginePackage],
    hw: &HardwareProfile,
    for_install: bool,
) -> RunEligibility {
    let req = &recipe.requirements;
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let mut has_unverified_requirement = false;

    if (!req.supported_os.is_empty() && !req.supported_os.contains(&hw.os))
        || (!engine.supported_os.is_empty() && !engine.supported_os.contains(&hw.os))
    {
        blockers.push(BlockReason::UnsupportedOs { os: hw.os });
    }
    if !req.supported_arch.is_empty() && !req.supported_arch.contains(&hw.arch) {
        blockers.push(BlockReason::UnsupportedArch { arch: hw.arch });
    }

    if for_install {
        if engine.install_mode == InstallMode::ExternalOnly {
            blockers.push(BlockReason::ExternalEngineOnly);
        } else if recipe.status != RecipeStatus::Verified {
            blockers.push(BlockReason::RecipeNotAutoInstallable {
                status: recipe.status,
            });
        }
    }

    if recipe.status == RecipeStatus::Preview {
        warnings.push(Warning::PreviewRecipe);
    }
    if req.pins_most_ram {
        warnings.push(Warning::HighRamUsage);
    }
    for dep in &req.required_external_deps {
        warnings.push(Warning::RuntimeDependencyRequired { name: dep.clone() });
    }

    let disk_required = recipe.download_bytes();
    if for_install && disk_required > 0 {
        match hw.disk_available {
            Some(avail) if avail < disk_required => {
                blockers.push(BlockReason::InsufficientDisk {
                    required: disk_required,
                    available: avail,
                });
            }
            Some(_) => {}
            None => {
                warnings.push(Warning::UnknownHardwareFact {
                    field: "disk_available".into(),
                });
            }
        }
    }

    let engine_backends = &engine.supported_backends;
    let engine_allows =
        |backend: Backend| engine_backends.is_empty() || engine_backends.contains(&backend);
    let cpu_allowed = req.supported_backends.contains(&Backend::Cpu) && engine_allows(Backend::Cpu);
    let gpu_backends: Vec<Backend> = req
        .supported_backends
        .iter()
        .copied()
        .filter(|b| *b != Backend::Cpu && engine_allows(*b))
        .collect();

    let mut selected_gpu: Option<&GpuDevice> = None;
    let mut selected_backend: Option<Backend> = None;

    if !gpu_backends.is_empty() {
        let mut candidates: Vec<GpuEvaluation<'_>> = hw
            .gpus
            .iter()
            .filter_map(|gpu| {
                let backend = backend_for_gpu(gpu.vendor, &gpu_backends)?;
                let matching_pkg = packages.iter().find(|p| {
                    p.engine == recipe.engine
                        && p.os == hw.os
                        && p.arch == hw.arch
                        && p.backend == backend
                });
                Some(evaluate_gpu_candidate(gpu, backend, recipe, matching_pkg))
            })
            .collect();

        // Pick compatible GPU first; prefer verified over unverified; prefer largest VRAM.
        candidates.sort_by(|a, b| {
            a.blockers
                .is_empty()
                .cmp(&b.blockers.is_empty())
                .reverse()
                .then_with(|| a.has_unverified.cmp(&b.has_unverified))
                .then_with(|| {
                    b.gpu
                        .vram_total
                        .unwrap_or(0)
                        .cmp(&a.gpu.vram_total.unwrap_or(0))
                })
        });

        if let Some(best) = candidates.into_iter().next() {
            if best.blockers.is_empty() {
                selected_gpu = Some(best.gpu);
                selected_backend = Some(best.backend);
                has_unverified_requirement |= best.has_unverified;
                warnings.extend(best.warnings);
            } else if cpu_allowed {
                selected_backend = Some(Backend::Cpu);
            } else {
                selected_gpu = Some(best.gpu);
                selected_backend = Some(best.backend);
                blockers.extend(best.blockers);
                warnings.extend(best.warnings);
            }
        } else if cpu_allowed {
            selected_backend = Some(Backend::Cpu);
        } else {
            blockers.push(BlockReason::NoCompatibleGpu);
        }
    } else if cpu_allowed {
        selected_backend = Some(Backend::Cpu);
    } else if !req.supported_backends.is_empty() {
        // The engine and recipe have no common backend on this installation.
        blockers.push(BlockReason::NoCompatibleGpu);
    }

    let fit = compute_fit_estimate(recipe, hw, selected_gpu, selected_backend, &mut warnings);
    warnings.push(Warning::UnverifiedLocalSpeed);

    RunEligibility {
        blockers,
        warnings,
        fit,
        selected_gpu: selected_gpu.map(|g| g.id.clone()),
        selected_backend,
        has_unverified_requirement,
    }
}

fn compute_fit_estimate(
    recipe: &ModelRecipe,
    hw: &HardwareProfile,
    gpu: Option<&GpuDevice>,
    selected_backend: Option<Backend>,
    warnings: &mut Vec<Warning>,
) -> FitEstimate {
    let req = &recipe.requirements;
    let disk_required = (recipe.download_bytes() > 0).then_some(recipe.download_bytes());
    let unified = gpu.is_some_and(|g| g.unified_memory);

    // On unified memory (Apple Silicon), VRAM and RAM share ONE physical pool.
    // Never sum them; compare the larger of the two hints against system RAM once.
    if unified {
        let needed_min = req
            .min_vram_bytes
            .into_iter()
            .chain(req.min_ram_bytes)
            .max();
        let needed_rec = req
            .recommended_vram_bytes
            .into_iter()
            .chain(req.recommended_ram_bytes)
            .max()
            .or(needed_min);
        let grade = match (hw.ram_total, needed_min, needed_rec) {
            (None, Some(_), _) => {
                warnings.push(Warning::UnknownHardwareFact {
                    field: "ram_total".into(),
                });
                FitGrade::Unknown
            }
            (Some(total), Some(min_b), Some(rec_b)) => {
                if total >= rec_b {
                    FitGrade::Comfortable
                } else if total >= min_b {
                    FitGrade::Tight
                } else {
                    FitGrade::Unlikely
                }
            }
            _ => FitGrade::Unknown,
        };
        if let (Some(avail), Some(min_b)) = (hw.ram_available, needed_min) {
            if avail < min_b {
                warnings.push(Warning::LowFreeRam {
                    required: min_b,
                    available: avail,
                });
            }
        }
        return FitEstimate {
            grade,
            vram_required: req.min_vram_bytes,
            ram_required: needed_min,
            disk_required,
            confidence: if grade == FitGrade::Unknown {
                Confidence::Unknown
            } else {
                Confidence::Estimated
            },
        };
    }

    let mut worst_grade: Option<FitGrade> = None;
    let mut bump_grade = |candidate: FitGrade| {
        worst_grade = Some(match worst_grade {
            None => candidate,
            Some(cur) => cur.max(candidate),
        });
    };

    // Check VRAM if required (incorporating AMD HIP-specific recommendation when present).
    // CPU fallback does not need GPU VRAM; grading it against a missing/foreign GPU
    // would hide a valid RAM fit behind an "unknown vram_total" warning.
    let vram_required = req
        .min_vram_bytes
        .filter(|_| selected_backend != Some(Backend::Cpu));
    if let Some(min_vram) = vram_required {
        let mut rec_vram = req.recommended_vram_bytes.unwrap_or(min_vram);
        if selected_backend == Some(Backend::Hip) {
            if let Some(hip_rec) = req.hip_recommended_vram_bytes {
                rec_vram = rec_vram.max(hip_rec);
            }
        }
        match gpu.and_then(|g| g.vram_total) {
            None => {
                warnings.push(Warning::UnknownHardwareFact {
                    field: "vram_total".into(),
                });
                bump_grade(FitGrade::Unknown);
            }
            Some(total) => {
                if total >= rec_vram {
                    bump_grade(FitGrade::Comfortable);
                } else if total >= min_vram {
                    bump_grade(FitGrade::Tight);
                } else {
                    bump_grade(FitGrade::Unlikely);
                }
                if let Some(free) = gpu.and_then(|g| g.vram_available) {
                    if free < min_vram {
                        warnings.push(Warning::LowFreeVram {
                            required: min_vram,
                            available: free,
                        });
                    }
                    if total > 0 && free.saturating_mul(2) < total {
                        warnings.push(Warning::GpuBusy { free, total });
                    }
                }
            }
        }
    }

    // Check system RAM if required.
    if let Some(min_ram) = req.min_ram_bytes {
        let rec_ram = req.recommended_ram_bytes.unwrap_or(min_ram);
        match hw.ram_total {
            None => {
                warnings.push(Warning::UnknownHardwareFact {
                    field: "ram_total".into(),
                });
                bump_grade(FitGrade::Unknown);
            }
            Some(total) => {
                if total >= rec_ram {
                    bump_grade(FitGrade::Comfortable);
                } else if total >= min_ram {
                    bump_grade(FitGrade::Tight);
                } else {
                    bump_grade(FitGrade::Unlikely);
                }
            }
        }
        if let Some(avail) = hw.ram_available {
            if avail < min_ram {
                warnings.push(Warning::LowFreeRam {
                    required: min_ram,
                    available: avail,
                });
            }
        }
    }

    let grade = worst_grade.unwrap_or(FitGrade::Unknown);
    FitEstimate {
        grade,
        vram_required,
        ram_required: req.min_ram_bytes,
        disk_required,
        confidence: if grade == FitGrade::Unknown {
            Confidence::Unknown
        } else {
            Confidence::Estimated
        },
    }
}
