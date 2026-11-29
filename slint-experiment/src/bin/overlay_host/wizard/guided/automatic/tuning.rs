//! Optional offline Strata tuning. The saved route always points at the last
//! verified configuration while the tuner and the experimental server run.

use super::{config, models, speech, text, SharedState, Window};
use anyhow::{ensure, Context, Result};
use overlay_backend::{ai::benchmark, local_ai};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) type Timings = [(f64, f64); 2];

pub(super) fn measure(cfg: &config::Config, cancel: &AtomicBool) -> Result<Timings> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut timings = [(0.0, 0.0); 2];
    for (index, timing) in timings.iter_mut().enumerate() {
        let sample = rt.block_on(benchmark::meeting_sample(
            cfg.ai_endpoint(false),
            index == 1,
            cancel,
        ))?;
        *timing = (
            sample.first_token_ms.context("no visible text")?,
            sample.total_ms,
        );
    }
    Ok(timings)
}

// Interleaved measurements in the upstream tuner establish the gain. Reject a
// candidate that regresses either user-facing latency outside a 10% allowance.
fn within_budget(before: Timings, after: Timings) -> bool {
    before
        .into_iter()
        .zip(after)
        .all(|((first, end), (next_first, next_end))| {
            next_first > 0.0
                && next_end > 0.0
                && next_first <= first * 1.10
                && next_end <= end * 1.10
        })
}

pub(super) fn run(
    cfg: &config::SharedConfig,
    state: &SharedState,
    cancel: &AtomicBool,
    weak: &Window,
    phrase: &speech::VerifiedSpeech,
) -> Result<&'static str> {
    let snapshot = cfg.read().clone();
    let ru = snapshot.ui_is_ru();
    let eligible = || {
        let unchanged = {
            let live = cfg.read();
            !live.deep_lock
                && models::unchanged(&live, &snapshot)
                && live.stt_backend() == snapshot.stt_backend()
        };
        unchanged
            && !cancel.load(Ordering::Acquire)
            && !state.lock().unwrap_or_else(|e| e.into_inner()).timer_active
    };
    let (busy, lifecycle) = {
        let app = state.lock().unwrap_or_else(|e| e.into_inner());
        (app.local_ai_busy.clone(), app.local_ai_lock.clone())
    };
    let _busy =
        slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy).context("model busy")?;
    let lock_engine = || local_ai::blocking_acquire_lifecycle(&lifecycle).context("model busy");
    let found = local_ai::adopted_strata().context("no local Strata configuration")?;
    let owned =
        || local_ai::running_strata_location() == Some((found.dir.clone(), found.config.clone()));
    ensure!(
        eligible()
            && owned()
            && snapshot.ai_provider == "local"
            && local_ai::is_managed_strata_endpoint(&snapshot.ai_local_base_url)
            && found.model == snapshot.ai_local_model,
        "active model changed"
    );
    super::show(
        weak,
        1,
        text(
            ru,
            "Measuring the current Strata profile…",
            "Измеряем скорость текущего профиля Strata…",
        )
        .into(),
    );
    let before = measure(&snapshot, cancel)?;
    ensure!(eligible() && owned(), "model busy");
    let root = local_ai::default_root();
    let progress = |event| super::progress(weak, event, ru);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let acquire = || rt.block_on(overlay_backend::ai::acquire_exclusive_ai());
    let mut candidate = None;
    let trial = (|| -> Result<bool> {
        let permit = acquire()?;
        let guard = lock_engine()?;
        ensure!(eligible() && owned(), "settings changed");
        local_ai::stop_strata();
        super::show(
            weak,
            1,
            text(
                ru,
                "Strata is comparing engine settings. You can cancel this test.",
                "Strata сравнивает настройки движка. Проверку можно отменить.",
            )
            .into(),
        );
        // A call started from the bar or a privacy lock cancels an idle tune.
        // The channel also wakes the monitor immediately at ordinary completion.
        candidate = std::thread::scope(|scope| {
            let (finished, watch) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    watch.recv_timeout(std::time::Duration::from_millis(500))
                {
                    if !eligible() {
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                }
            });
            let trial = local_ai::tuned_meeting_config(&found, cancel);
            drop(finished);
            trial
        })?;
        let Some(path) = &candidate else {
            return Ok(false);
        };
        ensure!(eligible(), "settings changed");
        ensure!(
            local_ai::start_strata_at(&root, &found.dir, path, cancel, &progress)
                == local_ai::StrataStart::Ready,
            "candidate failed to start"
        );
        drop(guard);
        drop(permit);
        super::show(
            weak,
            1,
            text(
                ru,
                "Checking the new profile with the recorded phrase and two meeting questions…",
                "Проверяем новый профиль на записанной фразе и двух вопросах по созвону…",
            )
            .into(),
        );
        phrase.recheck(&snapshot)?;
        ensure!(
            eligible() && within_budget(before, measure(&snapshot, cancel)?),
            "performance or route changed"
        );
        let _guard = lock_engine()?;
        ensure!(
            local_ai::running_strata_location()
                .is_some_and(|(_, running)| running.as_path() == &**path),
            "candidate is no longer active"
        );
        let mut live = cfg.write();
        ensure!(
            !cancel.load(Ordering::Acquire)
                && !live.deep_lock
                && models::unchanged(&live, &snapshot)
                && live.stt_backend() == snapshot.stt_backend(),
            "settings changed"
        );
        let mut next = live.clone();
        next.ai_strata_config = path.to_string_lossy().into_owned();
        // Keep the file before saving a reference to it. A failed settings save
        // removes just this candidate after the original server is back.
        let retained = candidate.take().context("missing candidate")?.keep()?;
        if let Err(error) = config::save(&next) {
            let _ = std::fs::remove_file(retained);
            return Err(error);
        }
        local_ai::set_adopted_strata(&next.ai_strata_dir, &next.ai_strata_config);
        *live = next;
        Ok(true)
    })();
    if matches!(trial, Ok(true)) {
        return Ok(text(
            ru,
            "The faster Strata profile passed both checks and was saved.",
            "Новый профиль Strata прошёл проверки скорости и речи и сохранён.",
        ));
    }
    let _permit = acquire()?;
    let _guard = lock_engine()?;
    let restore = {
        let live = cfg.read();
        !live.deep_lock && models::unchanged(&live, &snapshot)
    };
    if !restore
        && candidate.as_ref().is_some_and(|p| {
            local_ai::running_strata_location()
                .is_some_and(|(_, running)| running.as_path() == &**p)
        })
    {
        local_ai::stop_strata();
    }
    if restore && !owned() {
        ensure!(
            local_ai::start_strata_at(
                &root,
                &found.dir,
                &found.config,
                &AtomicBool::new(false),
                &progress
            ) == local_ai::StrataStart::Ready,
            "original server is unavailable"
        );
    }
    // A rejected candidate's temporary file lives until the server has stopped.
    drop(candidate);
    ensure!(restore && owned(), "settings changed");
    Ok(text(
        ru,
        "The original Strata profile is running.",
        "Работает прежний профиль Strata.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slower_long_answers_or_missing_first_tokens_reject_a_preset() {
        let before = [(200.0, 500.0), (500.0, 800.0)];
        assert!(within_budget(before, [(180.0, 480.0), (470.0, 760.0)]));
        assert!(!within_budget(before, [(180.0, 480.0), (470.0, 990.0)]));
        assert!(!within_budget(before, [(0.0, 300.0), (450.0, 750.0)]));
    }
}
