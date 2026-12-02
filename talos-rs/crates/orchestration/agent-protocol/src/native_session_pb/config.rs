use super::*;

pub(super) fn encode_value(value: AgentNativeConfigValue) -> pb::AgentNativeConfigValue {
    use pb::agent_native_config_value::Value;
    pb::AgentNativeConfigValue {
        value: Some(match value {
            AgentNativeConfigValue::Id { value } => Value::Id(value),
            AgentNativeConfigValue::Boolean { value } => Value::Boolean(value),
        }),
    }
}

pub(super) fn decode_value(
    value: pb::AgentNativeConfigValue,
) -> TalosResult<AgentNativeConfigValue> {
    use pb::agent_native_config_value::Value;
    Ok(match value.value.ok_or_else(invalid)? {
        Value::Id(value) => AgentNativeConfigValue::Id { value },
        Value::Boolean(value) => AgentNativeConfigValue::Boolean { value },
    })
}

pub(super) fn encode_option(value: AgentNativeConfigOption) -> pb::AgentNativeConfigOption {
    use pb::agent_native_config_kind::Kind;
    pb::AgentNativeConfigOption {
        config_id: value.config_id,
        name: value.name,
        description: value.description,
        category: value.category.map(encode_category),
        kind: Some(pb::AgentNativeConfigKind {
            kind: Some(match value.kind {
                AgentNativeConfigKind::Select {
                    current_value,
                    options,
                } => Kind::Select(pb::AgentNativeConfigSelect {
                    current_value,
                    options: Some(encode_choices(options)),
                }),
                AgentNativeConfigKind::Boolean { current_value } => Kind::Boolean(current_value),
                AgentNativeConfigKind::Unsupported { kind } => Kind::UnsupportedKind(kind),
            }),
        }),
    }
}

pub(super) fn decode_option(
    value: pb::AgentNativeConfigOption,
) -> TalosResult<AgentNativeConfigOption> {
    use pb::agent_native_config_kind::Kind;
    Ok(AgentNativeConfigOption {
        config_id: value.config_id,
        name: value.name,
        description: value.description,
        category: value.category.map(decode_category).transpose()?,
        kind: match value.kind.ok_or_else(invalid)?.kind.ok_or_else(invalid)? {
            Kind::Select(value) => AgentNativeConfigKind::Select {
                current_value: value.current_value,
                options: decode_choices(value.options.ok_or_else(invalid)?)?,
            },
            Kind::Boolean(current_value) => AgentNativeConfigKind::Boolean { current_value },
            Kind::UnsupportedKind(kind) => AgentNativeConfigKind::Unsupported { kind },
        },
    })
}

fn encode_category(value: AgentNativeConfigCategory) -> pb::AgentNativeConfigCategory {
    use pb::agent_native_config_category::Category;
    pb::AgentNativeConfigCategory {
        category: Some(match value {
            AgentNativeConfigCategory::Mode => Category::Mode(pb::Empty {}),
            AgentNativeConfigCategory::Model => Category::Model(pb::Empty {}),
            AgentNativeConfigCategory::ModelConfig => Category::ModelConfig(pb::Empty {}),
            AgentNativeConfigCategory::ThoughtLevel => Category::ThoughtLevel(pb::Empty {}),
            AgentNativeConfigCategory::Speed => Category::Speed(pb::Empty {}),
            AgentNativeConfigCategory::Unsupported { kind } => Category::UnsupportedKind(kind),
        }),
    }
}

fn decode_category(value: pb::AgentNativeConfigCategory) -> TalosResult<AgentNativeConfigCategory> {
    use pb::agent_native_config_category::Category;
    Ok(match value.category.ok_or_else(invalid)? {
        Category::Mode(_) => AgentNativeConfigCategory::Mode,
        Category::Model(_) => AgentNativeConfigCategory::Model,
        Category::ModelConfig(_) => AgentNativeConfigCategory::ModelConfig,
        Category::ThoughtLevel(_) => AgentNativeConfigCategory::ThoughtLevel,
        Category::Speed(_) => AgentNativeConfigCategory::Speed,
        Category::UnsupportedKind(kind) => AgentNativeConfigCategory::Unsupported { kind },
    })
}

fn encode_choice(value: AgentNativeConfigChoice) -> pb::AgentNativeConfigChoice {
    pb::AgentNativeConfigChoice {
        value: value.value,
        name: value.name,
        description: value.description,
    }
}
fn decode_choice(value: pb::AgentNativeConfigChoice) -> AgentNativeConfigChoice {
    AgentNativeConfigChoice {
        value: value.value,
        name: value.name,
        description: value.description,
    }
}

fn encode_choices(value: AgentNativeConfigChoices) -> pb::AgentNativeConfigChoices {
    use pb::agent_native_config_choices::Choices;
    pb::AgentNativeConfigChoices {
        choices: Some(match value {
            AgentNativeConfigChoices::Ungrouped(options) => {
                Choices::Ungrouped(pb::AgentNativeConfigChoiceList {
                    options: options.into_iter().map(encode_choice).collect(),
                })
            }
            AgentNativeConfigChoices::Grouped(groups) => {
                Choices::Grouped(pb::AgentNativeConfigGroupList {
                    groups: groups
                        .into_iter()
                        .map(|group| pb::AgentNativeConfigGroup {
                            group_id: group.group_id,
                            name: group.name,
                            options: group.options.into_iter().map(encode_choice).collect(),
                        })
                        .collect(),
                })
            }
        }),
    }
}

fn decode_choices(value: pb::AgentNativeConfigChoices) -> TalosResult<AgentNativeConfigChoices> {
    use pb::agent_native_config_choices::Choices;
    Ok(match value.choices.ok_or_else(invalid)? {
        Choices::Ungrouped(value) => AgentNativeConfigChoices::Ungrouped(
            value.options.into_iter().map(decode_choice).collect(),
        ),
        Choices::Grouped(value) => AgentNativeConfigChoices::Grouped(
            value
                .groups
                .into_iter()
                .map(|group| AgentNativeConfigGroup {
                    group_id: group.group_id,
                    name: group.name,
                    options: group.options.into_iter().map(decode_choice).collect(),
                })
                .collect(),
        ),
    })
}

pub(super) fn encode_available(
    value: AgentNativeAvailableCommand,
) -> pb::AgentNativeAvailableCommand {
    use pb::agent_native_available_command::Value;
    pb::AgentNativeAvailableCommand {
        value: Some(match value {
            AgentNativeAvailableCommand::Command {
                name,
                description,
                input,
            } => Value::Command(pb::AgentNativeCommand {
                name,
                description,
                input: input.map(|input| {
                    use pb::agent_native_command_input::Input;
                    pb::AgentNativeCommandInput {
                        input: Some(match input {
                            AgentNativeCommandInput::Text { hint } => Input::TextHint(hint),
                            AgentNativeCommandInput::Unsupported { kind } => {
                                Input::UnsupportedKind(kind)
                            }
                        }),
                    }
                }),
            }),
            AgentNativeAvailableCommand::Skill {
                name,
                description,
                path,
            } => Value::Skill(pb::AgentNativeSkill {
                name,
                description,
                path,
            }),
            AgentNativeAvailableCommand::Unsupported {
                kind,
                name,
                description,
            } => Value::Unsupported(pb::AgentNativeUnsupportedCommand {
                kind,
                name,
                description,
            }),
        }),
    }
}

pub(super) fn decode_available(
    value: pb::AgentNativeAvailableCommand,
) -> TalosResult<AgentNativeAvailableCommand> {
    use pb::agent_native_available_command::Value;
    Ok(match value.value.ok_or_else(invalid)? {
        Value::Command(value) => AgentNativeAvailableCommand::Command {
            name: value.name,
            description: value.description,
            input: value
                .input
                .map(|input| -> TalosResult<_> {
                    use pb::agent_native_command_input::Input;
                    Ok(match input.input.ok_or_else(invalid)? {
                        Input::TextHint(hint) => AgentNativeCommandInput::Text { hint },
                        Input::UnsupportedKind(kind) => {
                            AgentNativeCommandInput::Unsupported { kind }
                        }
                    })
                })
                .transpose()?,
        },
        Value::Skill(value) => AgentNativeAvailableCommand::Skill {
            name: value.name,
            description: value.description,
            path: value.path,
        },
        Value::Unsupported(value) => AgentNativeAvailableCommand::Unsupported {
            kind: value.kind,
            name: value.name,
            description: value.description,
        },
    })
}
