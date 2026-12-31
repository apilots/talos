//! Optional binary WebSocket messages for the high-frequency stream frames.
//! Metadata, authorization, handshakes and errors retain the v1 JSON schema.
use super::{invalid, HostToRelay, RelayToHost, TalosResult, RELAY_CHUNK_BYTES};

pub const RELAY_CODEC_HEADER: &str = "x-talos-relay-codec";
pub const RELAY_COMPACT_CODEC: &str = "compact-v1";

const DATA: u8 = 1;
const END: u8 = 2;
const WINDOW: u8 = 3;
const CANCEL: u8 = 4;

// The WebSocket boundary supplies the payload length. Both integer fields
// are big endian. Never allocate based on a length supplied by the peer.
fn packet(tag: u8, id: u64, counter: Option<u64>, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + 8 * usize::from(counter.is_some()) + payload.len());
    out.push(tag);
    out.extend_from_slice(&id.to_be_bytes());
    if let Some(value) = counter {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn integer(input: &[u8]) -> TalosResult<u64> {
    let bytes = input
        .try_into()
        .map_err(|_| invalid("Invalid relay integer."))?;
    Ok(u64::from_be_bytes(bytes))
}

// Both directions have the same stream vocabulary and validation rules.
macro_rules! compact_frames {
    ($frame:ty) => {
        impl $frame {
            /// Encode a validated outbound frame. Other variants use JSON.
            pub fn compact_bytes(&self) -> Option<Vec<u8>> {
                Some(match self {
                    Self::Data {
                        stream_id,
                        sequence,
                        data,
                    } => packet(DATA, *stream_id, Some(*sequence), data),
                    Self::End { stream_id } => packet(END, *stream_id, None, &[]),
                    Self::Window {
                        stream_id,
                        acknowledged,
                    } => packet(WINDOW, *stream_id, Some(*acknowledged), &[]),
                    Self::Cancel { stream_id } => packet(CANCEL, *stream_id, None, &[]),
                    _ => return None,
                })
            }

            pub fn from_compact(bytes: &[u8]) -> TalosResult<Self> {
                let Some((head, tail)) = bytes.split_at_checked(9) else {
                    return Err(invalid("Truncated compact relay frame."));
                };
                let stream_id = integer(&head[1..])?;
                let frame = match head[0] {
                    DATA if tail.len() > 8 && tail.len() <= 8 + RELAY_CHUNK_BYTES => Self::Data {
                        stream_id,
                        sequence: integer(&tail[..8])?,
                        data: tail[8..].to_vec(),
                    },
                    WINDOW => Self::Window {
                        stream_id,
                        acknowledged: integer(tail)?,
                    },
                    END if tail.is_empty() => Self::End { stream_id },
                    CANCEL if tail.is_empty() => Self::Cancel { stream_id },
                    _ => return Err(invalid("Invalid compact relay frame.")),
                };
                frame.validate()?;
                Ok(frame)
            }
        }
    };
}
compact_frames!(HostToRelay);
compact_frames!(RelayToHost);
