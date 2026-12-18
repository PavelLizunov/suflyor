use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use super::super::adapter::{
    CommandLaunchSpec, EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer,
    PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{probe_openai_compatible_server, ProbeResult};
use super::super::types::{
    Backend, BlockReason, EngineDescriptor, EngineId, EnginePackage, FitEstimate, HardwareProfile,
    Os, RecipeStatus, RunEligibility, Warning,
};

use super::super::basalt_setup::{library_dirs, library_env, managed_pack, runtime_dir};

pub const BASALT_DEFAULT_PORT: u16 = 8092;

/// Host-side environment verification results for Basalt (CUDA 13 shared libs,
/// isolated Python venv, and `basalt doctor`). Injectable for deterministic tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasaltEnvStatus {
    pub cuda13_libs_available: bool,
    pub isolated_venv_ready: bool,
    pub doctor_ok: bool,
    pub detail: String,
}

/// Check whether required CUDA 13 cuBLAS libraries exist on the host.
#[must_use]
pub fn detect_cuda13_libraries(os: Os, extra_search_dirs: &[PathBuf]) -> bool {
    let required: &[&str] = match os {
        Os::Windows => &["cublas64_13.dll", "cublasLt64_13.dll"],
        Os::Linux => &["libcublas.so.13", "libcublasLt.so.13"],
        _ => return false,
    };

    let mut dirs: Vec<PathBuf> = extra_search_dirs.to_vec();
    if let Ok(cuda_path) = std::env::var("CUDA_PATH") {
        let base = PathBuf::from(cuda_path);
        dirs.push(base.join("bin"));
        dirs.push(base.join("lib64"));
        dirs.push(base.join("lib"));
    }
    if os == Os::Windows {
        if let Ok(path_var) = std::env::var("PATH") {
            dirs.extend(std::env::split_paths(&path_var));
        }
        dirs.push(PathBuf::from(r"C:\Windows\System32"));
    } else if os == Os::Linux {
        if let Ok(ld) = std::env::var("LD_LIBRARY_PATH") {
            dirs.extend(std::env::split_paths(&ld));
        }
        for std_dir in [
            "/usr/local/cuda/lib64",
            "/usr/local/cuda-13/lib64",
            "/usr/local/cuda-13.0/lib64",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
        ] {
            dirs.push(PathBuf::from(std_dir));
        }
    }

    required
        .iter()
        .all(|lib| dirs.iter().any(|dir| dir.join(lib).is_file()))
}

#[must_use]
pub fn basalt_venv_python(install_root: &Path) -> PathBuf {
    let venv = runtime_dir(install_root).join(".venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        let py3 = venv.join("bin").join("python3");
        if py3.is_file() {
            py3
        } else {
            venv.join("bin").join("python")
        }
    }
}

#[must_use]
pub fn basalt_binary_path(install_root: &Path) -> PathBuf {
    let dir = runtime_dir(install_root).join("bin");
    if cfg!(windows) {
        dir.join("basalt.exe")
    } else {
        dir.join("basalt")
    }
}

/// Run `basalt doctor` windowlessly (`no_window`) to verify the installed Basalt
/// binary and isolated environment on the host.
pub fn run_basalt_doctor(install_root: &Path) -> BasaltEnvStatus {
    let basalt_dir = runtime_dir(install_root);
    let cuda_libs = detect_cuda13_libraries(Os::current(), &library_dirs(&basalt_dir));
    let venv_py = basalt_venv_python(install_root);
    let venv_ready = venv_py.is_file();
    let bin = basalt_binary_path(install_root);
    if !bin.is_file() {
        return BasaltEnvStatus {
            cuda13_libs_available: cuda_libs,
            isolated_venv_ready: venv_ready,
            doctor_ok: false,
            detail: "basalt binary is not installed".into(),
        };
    }

    let mut cmd = Command::new(&bin);
    crate::download::no_window(&mut cmd);
    // 0.7.x predates doctor. Its server parser still verifies that Python loads.
    if basalt_dir.join("uv.lock").is_file() {
        cmd.arg("doctor");
    } else {
        cmd.args(["serve", "--help"]);
    }
    if let Some((key, value)) = library_env(&basalt_dir) {
        cmd.env(key, value);
    }
    cmd.current_dir(&basalt_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if venv_ready {
        cmd.env("VIRTUAL_ENV", basalt_dir.join(".venv"));
    }
    let mut check = || -> Result<bool> {
        if !venv_ready || !cuda_libs {
            return Ok(false);
        }
        let mut child = crate::local_ai::spawn_owned(&mut cmd)?;
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            if start.elapsed().as_secs() >= 15 {
                crate::local_ai::terminate_child_tree(child);
                return Ok(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    let ok = check().unwrap_or(false);
    BasaltEnvStatus {
        cuda13_libs_available: cuda_libs,
        isolated_venv_ready: venv_ready,
        doctor_ok: ok,
        detail: if ok {
            "Basalt ready"
        } else {
            "Check Basalt, Python and CUDA 13"
        }
        .into(),
    }
}

/// Convert a catalog GPU identifier (`"nvidia:0"` or `"nvidia:1:GPU-uuid..."`)
/// into a valid `CUDA_VISIBLE_DEVICES` token (`"GPU-uuid..."` when present,
/// otherwise the integer index `"0"`). Never passes `"0:GPU-..."`.
#[must_use]
pub fn cuda_visible_device_from_gpu_id(gpu_id: &str) -> Option<&str> {
    let rest = gpu_id.strip_prefix("nvidia:")?;
    if rest.is_empty() {
        return None;
    }
    if let Some((idx, uuid)) = rest.split_once(':') {
        if uuid.starts_with("GPU-") || uuid.starts_with("MIG-") {
            return Some(uuid);
        }
        return (!idx.is_empty()).then_some(idx);
    }
    Some(rest)
}

pub struct BasaltAdapter {
    descriptor: EngineDescriptor,
}

impl BasaltAdapter {
    #[must_use]
    pub fn new(descriptor: EngineDescriptor) -> Self {
        Self { descriptor }
    }

    #[must_use]
    pub fn matching_package<'a>(
        packages: &'a [EnginePackage],
        hw: &HardwareProfile,
    ) -> Option<&'a EnginePackage> {
        packages.iter().find(|p| {
            p.engine == EngineId::Basalt
                && p.os == hw.os
                && p.arch == hw.arch
                && p.backend == Backend::Cuda
        })
    }

    /// Evaluate Basalt eligibility with an explicit host environment status
    /// (CUDA 13 libs, isolated venv, `basalt doctor`). Used both in production
    /// preflight checks and unit tests.
    #[must_use]
    pub fn evaluate_with_env(
        &self,
        ctx: &PlanContext<'_>,
        env_status: Option<&BasaltEnvStatus>,
    ) -> RunEligibility {
        let mut elig = evaluate_recipe_with_packages(
            ctx.recipe,
            &self.descriptor,
            ctx.packages,
            ctx.hw,
            ctx.for_install,
        );
        if ctx.recipe.engine != EngineId::Basalt {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
            return elig;
        }
        if Self::matching_package(ctx.packages, ctx.hw).is_none() {
            elig.blockers.push(BlockReason::MissingDependency {
                name: format!("basalt-package-{:?}-{:?}", ctx.hw.os, ctx.hw.arch),
            });
        }
        if let Some(env) = env_status {
            if !env.cuda13_libs_available {
                elig.blockers.push(BlockReason::MissingDependency {
                    name: "cuda-13-cublas-libs".into(),
                });
            }
            if !ctx.for_install {
                if !env.isolated_venv_ready {
                    elig.blockers.push(BlockReason::MissingDependency {
                        name: "basalt-isolated-venv".into(),
                    });
                }
                if !env.doctor_ok {
                    elig.blockers.push(BlockReason::MissingDependency {
                        name: format!("basalt-doctor ({})", env.detail),
                    });
                }
            }
        } else if !ctx.for_install
            && !detect_cuda13_libraries(ctx.hw.os, &library_dirs(&runtime_dir(&ctx.install_root)))
        {
            elig.warnings.push(Warning::RuntimeDependencyRequired {
                name: "cuda-13-cublas-libs".into(),
            });
        }
        elig
    }
}

impl EngineAdapter for BasaltAdapter {
    fn id(&self) -> EngineId {
        EngineId::Basalt
    }

    fn describe(&self) -> &EngineDescriptor {
        &self.descriptor
    }

    fn eligibility(&self, ctx: &PlanContext<'_>) -> RunEligibility {
        self.evaluate_with_env(ctx, None)
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.recipe.engine != EngineId::Basalt {
            bail!(
                "Basalt adapter cannot install recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        if ctx.recipe.status != RecipeStatus::Verified {
            bail!(
                "Basalt recipe '{}' is {:?} and cannot be auto-installed until verified",
                ctx.recipe.id,
                ctx.recipe.status
            );
        }
        let elig =
            evaluate_recipe_with_packages(ctx.recipe, &self.descriptor, ctx.packages, ctx.hw, true);
        if !elig.is_runnable() {
            bail!(
                "Basalt recipe '{}' is not eligible for install: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let pkg = Self::matching_package(ctx.packages, ctx.hw).ok_or_else(|| {
            anyhow::anyhow!(
                "no verified Basalt package for {:?}/{:?}",
                ctx.hw.os,
                ctx.hw.arch
            )
        })?;
        if pkg.artifacts.is_empty() || ctx.recipe.artifacts.is_empty() {
            bail!(
                "Basalt recipe '{}' lacks verified engine or model artifacts",
                ctx.recipe.id
            );
        }
        let total = pkg
            .artifacts
            .iter()
            .chain(ctx.recipe.artifacts.iter())
            .fold(0u64, |acc, a| acc.saturating_add(a.bytes));
        Ok(InstallPlan::BasaltManagedVenv {
            recipe_id: ctx.recipe.id.clone(),
            package_id: pkg.id.clone(),
            engine_artifacts: pkg.artifacts.clone(),
            model_artifacts: ctx.recipe.artifacts.clone(),
            total_download_bytes: total,
            target_dir: ctx.install_root.join("basalt"),
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != EngineId::Basalt {
            bail!(
                "Basalt adapter cannot launch recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        let plan_ctx = PlanContext {
            hw: ctx.hw,
            recipe: ctx.recipe,
            packages: ctx.packages,
            install_root: ctx.install_root.clone(),
            for_install: false,
        };
        let elig = self.eligibility(&plan_ctx);
        if !elig.is_runnable() {
            bail!(
                "Basalt cannot run '{}' on this machine: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let port = if ctx.port == 0 {
            self.descriptor.default_port.unwrap_or(BASALT_DEFAULT_PORT)
        } else {
            ctx.port
        };
        let basalt_dir = runtime_dir(&ctx.install_root);
        let executable = basalt_binary_path(&ctx.install_root);
        let model_file = managed_pack(&ctx.install_root, ctx.recipe);
        let mut args: Vec<OsString> = vec![
            OsString::from("serve"),
            OsString::from("--ram-reserve-mib"),
            OsString::from("6144"),
            OsString::from("--vram-reserve-mib"),
            OsString::from("1024"),
            OsString::from("--host"),
            OsString::from("127.0.0.1"),
            OsString::from("--port"),
            OsString::from(port.to_string()),
            OsString::from("--model"),
            model_file.into_os_string(),
            OsString::from("--alias"),
            OsString::from(&ctx.recipe.model_id),
        ];
        if ctx.context_tokens > 0 {
            args.push(OsString::from("--max-context"));
            args.push(OsString::from(ctx.context_tokens.to_string()));
        }
        // `--ple-io ram` ONLY when the recipe explicitly declares support AND
        // the caller requested spillover mode.
        if ctx.spillover_ram && ctx.recipe.capabilities.supports_ple_io_ram {
            args.push(OsString::from("--ple-io"));
            args.push(OsString::from("ram"));
        }

        if ctx.recipe.capabilities.vision {
            args.extend(["--vision".into(), "dynamic".into()]);
        }
        let mut env: Vec<_> = library_env(&basalt_dir).into_iter().collect();
        if let Some(gpu) = ctx.gpu_id.as_deref().or(elig.selected_gpu.as_deref()) {
            if let Some(cuda_device) = cuda_visible_device_from_gpu_id(gpu) {
                env.push((
                    OsString::from("CUDA_VISIBLE_DEVICES"),
                    OsString::from(cuda_device),
                ));
            }
        }
        let venv = basalt_dir.join(".venv");
        if venv.is_dir() {
            env.push((OsString::from("VIRTUAL_ENV"), venv.into_os_string()));
        }

        Ok(LaunchSpec::Command(CommandLaunchSpec {
            engine: EngineId::Basalt,
            executable,
            args,
            cwd: Some(basalt_dir),
            env,
            port,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            expected_model: ctx.recipe.model_id.clone(),
            device_id: ctx.gpu_id.clone().or(elig.selected_gpu),
        }))
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        probe_openai_compatible_server(ctx).context("probe Basalt readiness")
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::Owned {
                engine: EngineId::Basalt,
                child,
                ..
            } => {
                if let Some(child) = child.take() {
                    crate::local_ai::terminate_child_tree(child);
                }
                Ok(())
            }
            ManagedServer::Attached { .. } => Ok(()),
            _ => bail!("Basalt adapter cannot stop {:?}", server.engine()),
        }
    }
}
