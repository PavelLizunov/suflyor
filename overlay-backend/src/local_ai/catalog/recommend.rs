use super::eligibility::evaluate_recipe_with_packages;
use super::types::{FitGrade, Goal, HardwareProfile, RecipeStatus, Recommendation, RunEligibility};
use super::EngineCatalog;

/// Rank catalog recipes for the given hardware and goal.
///
/// Order:
/// 1. No structural blockers (`is_runnable`)
/// 2. Auto-recommendable (no unverified mandatory hardware requirement & not deprecated)
/// 3. Goal match
/// 4. Memory fit grade (`Comfortable` < `Tight` < `Unknown` < `Unlikely`)
/// 5. Already installed
/// 6. Engine priority (`Basalt` > `Strata` > `PolyStrata` > `Mlx` > `LlamaCpp` > `Plinth` > `Maya`)
/// 7. Smaller download bytes
#[must_use]
pub fn recommend_recipes(
    catalog: &EngineCatalog,
    hw: &HardwareProfile,
    goal: Goal,
    installed_recipe_ids: &[String],
) -> Vec<Recommendation> {
    let packages = &catalog.manifest().packages;
    let mut recs: Vec<(bool, Recommendation)> = catalog
        .manifest()
        .recipes
        .iter()
        .filter_map(|recipe| {
            let engine = catalog.engine(recipe.engine)?;
            let eligibility = evaluate_recipe_with_packages(recipe, engine, packages, hw, false);
            let installed = installed_recipe_ids.iter().any(|id| id == &recipe.id);
            let goal_match = recipe.goals.contains(&goal)
                || (goal == Goal::Vision && recipe.capabilities.vision);
            let auto_installable = recipe.is_auto_installable(engine)
                && evaluate_recipe_with_packages(recipe, engine, packages, hw, true).is_runnable();
            let auto_recommendable = eligibility.is_runnable()
                && !eligibility.has_unverified_requirement
                && recipe.status != RecipeStatus::Deprecated;
            let reason = build_reason(&eligibility, goal_match, recipe.status, auto_installable);

            Some((
                goal_match,
                Recommendation {
                    recipe_id: recipe.id.clone(),
                    engine: recipe.engine,
                    title: recipe.title.clone(),
                    eligibility,
                    auto_recommendable,
                    auto_installable,
                    installed,
                    download_bytes: recipe.download_bytes(),
                    reason,
                },
            ))
        })
        .collect();

    recs.sort_by(|(goal_a, a), (goal_b, b)| {
        b.eligibility
            .is_runnable()
            .cmp(&a.eligibility.is_runnable())
            .then_with(|| b.auto_recommendable.cmp(&a.auto_recommendable))
            .then_with(|| goal_b.cmp(goal_a))
            .then_with(|| a.eligibility.fit.grade.cmp(&b.eligibility.fit.grade))
            .then_with(|| b.installed.cmp(&a.installed))
            .then_with(|| b.auto_installable.cmp(&a.auto_installable))
            .then_with(|| a.engine.priority_rank().cmp(&b.engine.priority_rank()))
            .then_with(|| a.download_bytes.cmp(&b.download_bytes))
            .then_with(|| a.recipe_id.cmp(&b.recipe_id))
    });

    recs.into_iter().map(|(_, rec)| rec).collect()
}

fn build_reason(
    eligibility: &RunEligibility,
    goal_match: bool,
    status: RecipeStatus,
    auto_installable: bool,
) -> String {
    if !eligibility.is_runnable() {
        return "Incompatible with this machine's hardware or OS".to_string();
    }
    if eligibility.has_unverified_requirement {
        return "Compatible in principle, but required hardware facts could not be verified"
            .to_string();
    }
    let fit_label = match eligibility.fit.grade {
        FitGrade::Comfortable => "comfortable memory fit",
        FitGrade::Tight => "tight memory fit",
        FitGrade::Unknown => "unmeasured memory fit",
        FitGrade::Unlikely => "likely exceeds available memory",
    };
    let install_label = match (status, auto_installable) {
        (RecipeStatus::Preview, _) => "preview recipe (manual setup)",
        (RecipeStatus::Deprecated, _) => "deprecated recipe",
        (_, true) => "ready for managed install",
        (_, false) => "manual or external setup",
    };
    if goal_match {
        format!("Matches goal; {fit_label}; {install_label}")
    } else {
        format!("Compatible alternative; {fit_label}; {install_label}")
    }
}
