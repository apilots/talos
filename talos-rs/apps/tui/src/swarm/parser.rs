//! Pure argument parsing for `/swarm` subcommands.

/// Active filter and cursor parameters for `/swarm board`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SwarmBoardFilter {
    pub(crate) after_seq: Option<u64>,
    pub(crate) before_seq: Option<u64>,
    pub(crate) limit: Option<u32>,
    pub(crate) sender: Option<String>,
    pub(crate) recipient: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SwarmSubcommand {
    Help,
    Start {
        objective: String,
    },
    New {
        objective: String,
    },
    Resume {
        raw_args: String,
    },
    Confirm {
        swarm_id: Option<String>,
    },
    Status {
        swarm_id: Option<String>,
    },
    Board {
        swarm_id: Option<String>,
        filter: SwarmBoardFilter,
    },
    MessageMember {
        member_name: String,
        message: String,
    },
    SwitchMemberModel {
        member_name: String,
        provider: String,
        model_id: String,
    },
    Cancel {
        raw_args: String,
    },
}

pub(crate) fn parse_swarm_command(args: &str) -> Result<SwarmSubcommand, String> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Ok(SwarmSubcommand::Help);
    }
    let (head, rest) = split_first_token(trimmed);
    match head {
        "help" => Ok(SwarmSubcommand::Help),
        "start" => parse_non_empty_objective(rest, "start")
            .map(|objective| SwarmSubcommand::Start { objective }),
        "new" => parse_non_empty_objective(rest, "new")
            .map(|objective| SwarmSubcommand::New { objective }),
        "resume" => {
            let trimmed_rest = rest.trim();
            if trimmed_rest.is_empty() {
                Err("Usage: /swarm resume [swarm_id] <objective>".to_string())
            } else {
                Ok(SwarmSubcommand::Resume {
                    raw_args: trimmed_rest.to_string(),
                })
            }
        }
        "confirm" => parse_optional_id_command(rest, "confirm")
            .map(|swarm_id| SwarmSubcommand::Confirm { swarm_id }),
        "status" => parse_optional_id_command(rest, "status")
            .map(|swarm_id| SwarmSubcommand::Status { swarm_id }),
        "board" => parse_board_command(rest),
        "msg" => parse_msg_command(rest),
        "model" => parse_model_command(rest),
        "cancel" => Ok(SwarmSubcommand::Cancel {
            raw_args: rest.trim().to_string(),
        }),
        _ => Ok(SwarmSubcommand::Start {
            objective: trimmed.to_string(),
        }),
    }
}

pub(crate) fn split_first_token(input: &str) -> (&str, &str) {
    let trimmed = input.trim_start();
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    }
}

fn parse_non_empty_objective(rest: &str, name: &str) -> Result<String, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        Err(format!("Usage: /swarm {name} <objective>"))
    } else {
        Ok(trimmed.to_string())
    }
}

fn parse_optional_id_command(rest: &str, name: &str) -> Result<Option<String>, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    match tokens.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some((*id).to_string())),
        _ => Err(format!("Usage: /swarm {name} [swarm_id]")),
    }
}

fn parse_board_command(rest: &str) -> Result<SwarmSubcommand, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut swarm_id = None;
    let mut filter = SwarmBoardFilter::default();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if let Some((flag, inline_value)) = split_flag(token) {
            let value = match inline_value {
                Some(v) => v,
                None => {
                    index += 1;
                    tokens
                        .get(index)
                        .copied()
                        .ok_or_else(|| format!("Missing value for {flag}."))?
                }
            };
            match flag {
                "--after" => {
                    filter.after_seq = Some(
                        value
                            .parse::<u64>()
                            .map_err(|_| format!("Invalid --after sequence: `{value}`."))?,
                    );
                }
                "--before" => {
                    filter.before_seq = Some(
                        value
                            .parse::<u64>()
                            .map_err(|_| format!("Invalid --before sequence: `{value}`."))?,
                    );
                }
                "--limit" => {
                    let limit = value
                        .parse::<u32>()
                        .map_err(|_| format!("Invalid --limit value: `{value}`."))?;
                    if limit == 0 {
                        return Err("--limit must be greater than 0.".to_string());
                    }
                    filter.limit = Some(limit);
                }
                "--sender" => filter.sender = Some(value.to_string()),
                "--recipient" => filter.recipient = Some(value.to_string()),
                _ => return Err(format!("Unknown /swarm board flag: `{flag}`.")),
            }
        } else if swarm_id.is_none() {
            swarm_id = Some(token.to_string());
        } else {
            return Err(format!("Unexpected argument for /swarm board: `{token}`."));
        }
        index += 1;
    }
    if filter.after_seq.is_some() && filter.before_seq.is_some() {
        return Err("Use either --after or --before, not both.".to_string());
    }
    Ok(SwarmSubcommand::Board { swarm_id, filter })
}

fn split_flag(token: &str) -> Option<(&str, Option<&str>)> {
    if !token.starts_with("--") {
        return None;
    }
    match token.split_once('=') {
        Some((flag, value)) => Some((flag, Some(value))),
        None => Some((token, None)),
    }
}

fn parse_msg_command(rest: &str) -> Result<SwarmSubcommand, String> {
    let (member, text) = split_first_token(rest);
    let member_name = member.trim_start_matches('@').trim();
    let message = text.trim();
    if member_name.is_empty() || message.is_empty() {
        return Err("Usage: /swarm msg <member> <text>".to_string());
    }
    Ok(SwarmSubcommand::MessageMember {
        member_name: member_name.to_string(),
        message: message.to_string(),
    })
}

fn parse_model_command(rest: &str) -> Result<SwarmSubcommand, String> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() != 2 {
        return Err("Usage: /swarm model <member> <provider/model>".to_string());
    }
    let member_name = tokens[0].trim_start_matches('@').trim();
    let spec = tokens[1].trim();
    let (provider, model_id) = spec
        .split_once('/')
        .or_else(|| spec.split_once(':'))
        .ok_or_else(|| "Model must be specified as <provider/model>.".to_string())?;
    if member_name.is_empty() || provider.trim().is_empty() || model_id.trim().is_empty() {
        return Err("Usage: /swarm model <member> <provider/model>".to_string());
    }
    Ok(SwarmSubcommand::SwitchMemberModel {
        member_name: member_name.to_string(),
        provider: provider.trim().to_string(),
        model_id: model_id.trim().to_string(),
    })
}
