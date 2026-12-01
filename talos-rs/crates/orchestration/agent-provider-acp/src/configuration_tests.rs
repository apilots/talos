use agent_client_protocol::{v1, v2};
use talos_types::{ModelRef, ModelSelection, ReasoningEffort};

use super::{v1_next, v2_next};

fn selection(effort: Option<ReasoningEffort>) -> ModelSelection {
    ModelSelection::new(
        ModelRef {
            provider: "vendor".into(),
            id: "requested-model".into(),
        },
        effort,
    )
}

fn v2_options(model: &str, effort: &str) -> Vec<v2::schema::SessionConfigOption> {
    use v2::schema::{SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOption};
    vec![
        SessionConfigOption::select(
            "vendor-model",
            "Model",
            model,
            vec![SessionConfigSelectOption::new(
                "requested-model",
                "Requested",
            )],
        )
        .category(SessionConfigOptionCategory::Model),
        SessionConfigOption::select(
            "vendor-effort",
            "Reasoning",
            effort,
            vec![
                SessionConfigSelectOption::new("high", "High"),
                SessionConfigSelectOption::new("max", "Max"),
                SessionConfigSelectOption::new("low", "Low"),
            ],
        )
        .category(SessionConfigOptionCategory::ThoughtLevel),
    ]
}

#[test]
fn v2_changes_model_before_using_reasoning_options() {
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("previous-model", "high"),
            &selection(Some(ReasoningEffort::Max)),
        ),
        Some(v2::schema::SetSessionConfigOptionRequest::new(
            "session",
            "vendor-model",
            v2::schema::SessionConfigOptionValue::Id {
                value: "requested-model".into(),
            },
        )),
    );
}

#[test]
fn v2_preserves_max_as_an_independent_value() {
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("requested-model", "high"),
            &selection(Some(ReasoningEffort::Max)),
        ),
        Some(v2::schema::SetSessionConfigOptionRequest::new(
            "session",
            "vendor-effort",
            v2::schema::SessionConfigOptionValue::Id {
                value: "max".into(),
            },
        )),
    );
}

#[test]
fn v2_does_not_guess_reasoning_aliases() {
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("requested-model", "high"),
            &selection(Some(ReasoningEffort::Light)),
        ),
        None,
    );
}

#[test]
fn v2_missing_reasoning_selection_keeps_vendor_default() {
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("requested-model", "high"),
            &selection(None),
        ),
        None,
    );
}

#[test]
fn v2_ambiguous_model_category_is_not_selected() {
    let mut options = v2_options("previous-model", "high");
    options.push(options[0].clone());
    assert_eq!(v2_next(&"session".into(), &options, &selection(None)), None,);
}

#[test]
fn v2_unmatched_model_does_not_change_reasoning_for_another_model() {
    let mut requested = selection(Some(ReasoningEffort::Max));
    requested.model_ref.id = "unavailable-model".into();
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("requested-model", "high"),
            &requested,
        ),
        None,
    );
}

#[test]
fn v2_matching_configuration_needs_no_change() {
    assert_eq!(
        v2_next(
            &"session".into(),
            &v2_options("requested-model", "max"),
            &selection(Some(ReasoningEffort::Max)),
        ),
        None,
    );
}

#[test]
fn v2_uses_exact_grouped_model_ids() {
    use v2::schema::{SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectGroup};
    let options = vec![SessionConfigOption::select(
        "grouped-models",
        "Models",
        "previous-model",
        vec![SessionConfigSelectGroup::new(
            "vendor",
            "Vendor",
            vec![v2::schema::SessionConfigSelectOption::new(
                "requested-model",
                "Requested",
            )],
        )],
    )
    .category(SessionConfigOptionCategory::Model)];
    assert_eq!(
        v2_next(&"session".into(), &options, &selection(None)),
        Some(v2::schema::SetSessionConfigOptionRequest::new(
            "session",
            "grouped-models",
            v2::schema::SessionConfigOptionValue::Id {
                value: "requested-model".into(),
            },
        )),
    );
}

#[test]
fn v1_uses_the_negotiated_selector_id_and_wire_value() {
    let options = vec![v1::schema::SessionConfigOption::select(
        "actual-selector",
        "Models",
        "previous-model",
        vec![v1::schema::SessionConfigSelectOption::new(
            "requested-model",
            "Requested",
        )],
    )
    .category(v1::schema::SessionConfigOptionCategory::Model)];
    assert_eq!(
        v1_next(&"session".into(), &options, &selection(None)),
        Some(v1::schema::SetSessionConfigOptionRequest::new(
            "session",
            "actual-selector",
            v1::schema::SessionConfigOptionValue::ValueId {
                value: "requested-model".into(),
            },
        )),
    );
}
