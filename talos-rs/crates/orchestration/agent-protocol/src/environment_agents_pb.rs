//! Generated projections for the Agent definition transport.
use crate::generated_pb_codecs as gen;
#[cfg(test)]
use agent_pb as pb;

pub use gen::{
    decode_agent_definition_info, encode_agent_definition_info_infallible as definition_info_pb,
};

#[cfg(test)]
#[path = "environment_agents_pb_tests.rs"]
mod tests;
