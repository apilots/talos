//! Compare ordered user and assistant messages across native forks. Message IDs
//! can change across a fork and chunk boundaries can change across replays.
use super::*;
use sha2::{Digest, Sha256};

#[derive(PartialEq)]
pub(crate) struct Transcript(Vec<(&'static str, [u8; 32])>);

#[derive(Default)]
struct Proof {
    positions: HashMap<(&'static str, schema::MessageId), usize>,
    messages: Vec<(&'static str, String, Sha256)>,
}

impl Proof {
    fn observe(&mut self, update: &SessionUpdate) {
        let Some((role @ ("user" | "assistant"), id, (replace, content))) =
            message_fragment(update)
        else {
            return;
        };
        // V1 can omit IDs. Join only adjacent anonymous chunks of the same role.
        let index = if id.0.is_empty() {
            if self
                .messages
                .last()
                .is_some_and(|(r, key, _)| *r == role && key.is_empty())
            {
                self.messages.len() - 1
            } else {
                self.messages.len()
            }
        } else {
            *self
                .positions
                .entry((role, id.clone()))
                .or_insert(self.messages.len())
        };
        if index == self.messages.len() {
            self.messages.push((role, id.to_string(), Sha256::new()));
        }
        let hash = &mut self.messages[index].2;
        if replace {
            hash.reset();
        }
        for block in content {
            if let Some(text) = crate::output::content_text(block) {
                hash.update(text.as_bytes());
            } else {
                hash.update(serde_json::to_vec(block).unwrap_or_default());
            }
        }
    }

    fn finish(self, require_ids: bool) -> AgentResult<(String, Transcript)> {
        let mut transcript = Vec::with_capacity(self.messages.len());
        let mut last = String::new();
        for (role, id, hash) in self.messages {
            if require_ids && id.is_empty() {
                return Err(uncertain());
            }
            transcript.push((role, hash.finalize().into()));
            last = id;
        }
        let empty: [u8; 32] = Sha256::digest([]).into();
        if !matches!(transcript.last(), Some(("assistant",digest)) if digest != &empty) {
            return Err(uncertain());
        }
        Ok((last, Transcript(transcript)))
    }
}
pub(super) fn uncertain() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Cannot verify the latest completed native Turn for this worktree switch.",
    )
}

/// V1 Resume returns no messages. Load and close the same ID independently
/// to verify its transcript at both paths before publishing the attachment.
pub(crate) async fn load_transcript(
    handle: &Handle,
    id: &str,
    cwd: &std::path::Path,
) -> AgentResult<Transcript> {
    let mut proof = Proof::default();
    handle
        .replay(id, cwd, |update| proof.observe(&update))
        .await?;
    Ok(proof.finish(false)?.1)
}

pub(crate) async fn move_boundary(
    handle: &Handle,
    binding: &Binding,
    turn: &str,
) -> AgentResult<(schema::CursorId, Transcript)> {
    let anchor = binding.turn_ends.get(turn).ok_or_else(|| {
        TalosError::new(
            ErrorCode::Conflict,
            "No exact assistant anchor for the last completed Turn.",
        )
    })?;
    let mut resolver = ForkCursorResolver::new(anchor);
    let mut history = Proof::default();
    handle
        .replay(&binding.session_id, &binding.cwd, |update| {
            resolver.observe(&update);
            history.observe(&update);
        })
        .await?;
    let (last, transcript) = history.finish(true)?;
    if &last != anchor {
        return Err(uncertain());
    }
    Ok((
        resolver.resolve().ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                "No exact forkable cursor in the native transcript.",
            )
        })?,
        transcript,
    ))
}

pub(crate) async fn move_fork(
    handle: &Handle,
    binding: &mut Binding,
    target: &std::path::Path,
    turn: String,
    cursor: schema::CursorId,
    expected: Transcript,
) -> AgentResult<()> {
    let id = handle.fork(&binding.session_id, target, cursor).await?;
    if id.trim().is_empty()
        || id == binding.session_id
        || binding.segments.iter().any(|s| s.session_id == id)
    {
        return Err(uncertain());
    }
    let mut history = Proof::default();
    handle
        .replay(&id, target, |update| history.observe(&update))
        .await?;
    let (end, actual) = history.finish(true)?;
    if actual != expected {
        return Err(uncertain());
    }
    binding.archive();
    binding.session_id = id;
    binding.turn_ends.insert(turn, end);
    Ok(())
}

#[test]
fn worktree_proof_checks_the_prefix_even_for_long_transcripts() {
    let replay = |chunks: &[&str]| {
        let mut proof = Proof::default();
        for chunk in chunks {
            proof.observe(&SessionUpdate::UserMessageChunk(schema::ContentChunk::new(
                (*chunk).to_owned().into(),
                "u",
            )));
        }
        proof.observe(&SessionUpdate::AgentMessageChunk(
            schema::ContentChunk::new("done".into(), "a"),
        ));
        proof.finish(true).unwrap().1
    };
    let long = "a".repeat(MAX_EXECUTION_PAGE_BYTES);
    let expected = replay(&[&long, "b"]);
    assert!(expected == replay(&[&format!("{long}b")]));
    assert!(expected != replay(&[&long, "c"]));
    assert!(expected != replay(&[&format!("c{}b", &long[1..])]));
}
