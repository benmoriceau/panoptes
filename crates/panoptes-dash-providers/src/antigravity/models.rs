//! Antigravity models and their effort levels.
//!
//! `agy models` prints one slug per model and effort level (`gemini-4-neon-high`). They are
//! listed here as one model each (`gemini-4-neon`) with its levels, because `agy` takes
//! the two apart as well: `--model=gemini-4-neon --effort=high`. It rejects an effort that
//! contradicts the slug or that the model lacks, so both are checked before anything is launched,
//! stopped or typed.

use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::provider_support::process::validate_model_name;
use panoptes_dash_protocol::ModelOption;
use std::collections::BTreeSet;

/// The effort levels `agy` knows, lowest to highest. Each model accepts some of them.
const EFFORT_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

/// Parses `agy models` stdout (`<slug>\t<Display Name>` per line), skipping status lines without
/// a tab separator or with invalid slugs, and groups the slugs that differ only in effort.
pub(super) fn parse_agy_models_output(stdout: &str) -> Vec<ModelOption> {
    let mut slugs = BTreeSet::new();
    let rows: Vec<(String, &str)> = stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(slug, label)| Some((validate_model_name(slug).ok()?, label.trim())))
        .filter(|(slug, _)| slugs.insert(slug.clone()))
        .collect();

    let mut models: Vec<ModelOption> = Vec::new();
    for (slug, label) in &rows {
        // A base that is a slug of its own is another model: its rows stay apart.
        let grouped = split_row(slug, label).filter(|(base, ..)| !slugs.contains(*base));
        let (id, name, level) =
            grouped.map_or((slug.as_str(), *label, None), |(b, n, l)| (b, n, Some(l)));
        let index = models.iter().position(|m| m.id == id).unwrap_or_else(|| {
            models.push(ModelOption {
                id: id.to_string(),
                display_name: (!name.is_empty()).then(|| name.to_string()),
                effort_levels: Vec::new(),
            });
            models.len() - 1
        });
        models[index]
            .effort_levels
            .extend(level.map(str::to_string));
    }
    for model in &mut models {
        model.effort_levels.sort_by_key(|level| rank(level));
    }
    models
}

/// Splits a row such as `gemini-4-neon-high`, `Gemini Neon (High)` into model, name and level,
/// if the slug and the label both end in the same known level.
fn split_row<'a>(slug: &'a str, label: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    let (base, level) = split_slug(slug)?;
    let (name, shown) = label.strip_suffix(')')?.rsplit_once('(')?;
    shown
        .eq_ignore_ascii_case(level)
        .then(|| (base, name.trim_end(), level))
}

/// Splits `gemini-4-neon-high` into the model and its level, if it ends in a known one.
pub(super) fn split_slug(slug: &str) -> Option<(&str, &str)> {
    slug.rsplit_once('-')
        .filter(|(base, level)| !base.is_empty() && rank(level).is_some())
}

fn rank(level: &str) -> Option<usize> {
    EFFORT_LEVELS.iter().position(|known| *known == level)
}

/// Checks that `agy` can take the effort of `choice`: a level it knows, and the same one as in
/// the model's slug, if that has one.
///
/// # Errors
/// Why `agy` would reject it.
pub(super) fn check_effort(choice: &ModelChoice) -> Result<(), String> {
    let Some(effort) = choice.effort.as_deref() else {
        return Ok(());
    };
    if rank(effort).is_none() {
        let known = EFFORT_LEVELS.join(", ");
        return Err(format!("'{effort}' is not one of {known}"));
    }
    match choice.model.as_deref().and_then(split_slug) {
        Some((base, level)) if level != effort => Err(format!(
            "'{base}-{level}' already sets the effort to {level}; choose '{base}' for {effort}"
        )),
        _ => Ok(()),
    }
}

/// Checks that the model of `choice` has its effort level. Whatever `models` does not list passes:
/// it may be a custom model, or the list could not be read.
///
/// # Errors
/// Why `agy` would reject it.
pub(super) fn check_level(models: &[ModelOption], choice: &ModelChoice) -> Result<(), String> {
    let (Some(name), Some(effort)) = (choice.model.as_deref(), choice.effort.as_deref()) else {
        return Ok(());
    };
    let (base, in_slug) = split_slug(name).unzip();
    let Some(model) = models
        .iter()
        .find(|model| model.id == name)
        .or_else(|| models.iter().find(|model| Some(model.id.as_str()) == base))
    else {
        return Ok(());
    };
    let complete_slug = model.id == name && in_slug == Some(effort);
    if complete_slug || model.effort_levels.iter().any(|level| level == effort) {
        return Ok(());
    }
    Err(if model.effort_levels.is_empty() {
        format!("'{}' has no effort levels", model.id)
    } else {
        let levels = model.effort_levels.join(", ");
        format!("'{}' has no level '{effort}', only {levels}", model.id)
    })
}

/// Whether `slug`, which may include an effort level, is one of `models`.
pub(super) fn is_listed(models: &[ModelOption], slug: &str) -> bool {
    models.iter().any(|model| {
        model.id == slug
            || split_slug(slug).is_some_and(|(base, level)| {
                model.id == base && model.effort_levels.iter().any(|known| known == level)
            })
    })
}

/// The slug that stands for `model` at `effort`, as `/model` takes it.
pub(super) fn slug(model: &str, effort: Option<&str>) -> String {
    match effort {
        Some(effort) if split_slug(model).is_none() => format!("{model}-{effort}"),
        _ => model.to_string(),
    }
}

/// The `agy` flags for `choice`. An effort without a model is left out: it could contradict the
/// model `agy` picks.
pub(super) fn model_args(choice: &ModelChoice) -> Vec<String> {
    let Some(model) = &choice.model else {
        return Vec::new();
    };
    let effort = choice
        .effort
        .iter()
        .map(|effort| format!("--effort={effort}"));
    std::iter::once(format!("--model={model}"))
        .chain(effort)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    /// Real `agy models` output (1.6.7), shortened.
    const MODELS: &str = "Fetching available models...\n\
        gemini-4-neon-high\tGemini Neon (High)\n\
        gemini-4-neon-xhigh\tGemini Neon (XHigh)\n\
        gemini-4-neon-medium\tGemini Neon (Medium)\n\
        gemini-4-neon-low\tGemini Neon (Low)\n\
        gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
        claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
        claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
        claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";

    fn summary(stdout: &str) -> Vec<String> {
        parse_agy_models_output(stdout)
            .into_iter()
            .map(|m| {
                let name = m.display_name.unwrap_or_default();
                format!("{}|{name}|{}", m.id, m.effort_levels.join(","))
            })
            .collect()
    }

    #[test]
    fn slugs_are_grouped_into_models_with_levels_lowest_first() {
        assert_eq!(
            summary(MODELS),
            [
                "gemini-4-neon|Gemini Neon|low,medium,high,xhigh",
                "gemini-pro-orchestrator-neon|Orchestrator (Neon)|",
                "gemini-pro-orchestrator|Orchestrator (Carbon)|",
                "claude-opus-5-5|Claude Opus 5.5|low,medium,high",
            ]
        );
    }

    #[rstest]
    #[case::label_without_level("m-high\tModel M\n", &["m-high|Model M|"])]
    #[case::label_with_another_level("m-high\tModel M (Low)\n", &["m-high|Model M (Low)|"])]
    #[case::base_is_a_model("m\tM\nm-high\tM (High)\n", &["m|M|", "m-high|M (High)|"])]
    #[case::repeated_row("m-low\tM (Low)\nm-low\tM (Low)\n", &["m|M|low"])]
    #[case::bad_slugs("--yolo\tYolo\na b\tSpace\n", &[])]
    #[case::no_label("m-high\t\n", &["m-high||"])]
    fn other_rows_are_left_as_they_are(#[case] stdout: &str, #[case] expected: &[&str]) {
        assert_eq!(summary(stdout), expected);
    }

    #[rstest]
    #[case::with_level("gemini-4-neon-high", true)]
    #[case::without_levels("gemini-pro-orchestrator", true)]
    #[case::base_alone("gemini-4-neon", true)]
    #[case::withdrawn_level("gemini-4-neon-max", false)]
    #[case::withdrawn_model("gemini-3-high", false)]
    #[case::display_name("Gemini Neon (High)", false)]
    fn a_slug_is_looked_up_with_its_level(#[case] slug: &str, #[case] listed: bool) {
        assert_eq!(is_listed(&parse_agy_models_output(MODELS), slug), listed);
    }

    #[rstest]
    #[case::none(Some("m-high"), None, true)]
    #[case::base(Some("m"), Some("low"), true)]
    #[case::same_as_slug(Some("m-high"), Some("high"), true)]
    #[case::contradicts_slug(Some("m-high"), Some("low"), false)]
    #[case::unknown(Some("m"), Some("bogus"), false)]
    #[case::unknown_without_model(None, Some("bogus"), false)]
    fn efforts_are_checked(
        #[case] model: Option<&str>,
        #[case] effort: Option<&str>,
        #[case] accepted: bool,
    ) {
        let checked = check_effort(&ModelChoice::new(model, effort));
        assert_eq!(checked.is_ok(), accepted, "{checked:?}");
    }

    #[rstest]
    #[case::base("m", Some("low"), "m-low")]
    #[case::already_in_slug("m-low", Some("low"), "m-low")]
    #[case::no_effort("m", None, "m")]
    fn slugs_carry_the_effort(
        #[case] model: &str,
        #[case] effort: Option<&str>,
        #[case] expected: &str,
    ) {
        assert_eq!(slug(model, effort), expected);
    }

    #[test]
    fn an_effort_without_a_model_is_left_out() {
        assert!(model_args(&ModelChoice::new(None, Some("low"))).is_empty());
        assert_eq!(
            model_args(&ModelChoice::new(Some("m"), Some("low"))),
            ["--model=m", "--effort=low"]
        );
    }
}
