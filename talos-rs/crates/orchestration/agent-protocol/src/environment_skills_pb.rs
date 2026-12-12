//! Lossless projections of canonical skills DTOs; routing stays outside business params.
pub use crate::generated_pb_codecs::encode_skills_list_params as encode_list_skills_params;

use super::environment_pb::invalid;
use crate::generated_pb_codecs as gen;
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::*;

pub fn decode_list_skills_params(
    value: Option<pb::SkillsListParams>,
) -> TalosResult<SkillsListRequest> {
    gen::decode_skills_list_params(value.ok_or_else(invalid)?)
}
