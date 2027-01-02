//! Bounded image derivatives for gallery cards. The caller owns the capability
//! and supplies its authorized bytes only after a processing slot is available.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    future::Future,
    io::Cursor,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

const EDGE: u32 = 320;
const PIXELS: u64 = 12 * 1024 * 1024;
pub(crate) const MAX_INPUT: u64 = 16 * 1024 * 1024;
static JOBS: Semaphore = Semaphore::const_new(2);

/// Preserve read errors. Unsupported inputs and codec failures use the original
/// representation. Keep the permit until blocking work ends even on cancellation.
pub async fn render_thumbnail<E>(
    owner: &str,
    mime: &str,
    source: impl Future<Output = Result<Vec<u8>, E>>,
) -> Result<Option<Vec<u8>>, E> {
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        _ => return Ok(None),
    };
    let slot = JOBS.acquire().await.expect("permanent thumbnail semaphore");
    let bytes = source.await?;
    if bytes.len() as u64 > MAX_INPUT {
        return Ok(None);
    }
    let owner = owner.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let key = cache_key(&owner, format, &bytes);
        CARDS.render(key, || encode(&bytes, format))
    })
    .await;
    Ok(result.unwrap_or_default())
}

// No capability, path, metadata, or source bytes survive a request. The
// renderer can reuse work across newly issued grants only after a full read.
fn cache_key(owner: &str, format: ImageFormat, bytes: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update((owner.len() as u64).to_le_bytes())
        .chain_update(owner.as_bytes())
        .chain_update([u8::from(format == ImageFormat::Png)])
        .chain_update(bytes)
        .finalize()
        .into()
}

const MAX_CARDS: usize = 64;
const MAX_CARD_BYTES: usize = 256 * 1024;
const TTL: Duration = Duration::from_secs(30);
static CARDS: Cards = Cards(Mutex::new(VecDeque::new()));

#[derive(Default)]
struct Cards(Mutex<VecDeque<Entry>>);
struct Entry {
    key: [u8; 32],
    started: Instant,
    value: Arc<OnceLock<Option<Vec<u8>>>>,
}

impl Cards {
    fn render(&self, key: [u8; 32], encode: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        let cell = {
            let mut entries = self.0.lock().unwrap();
            while entries.front().is_some_and(|e| e.started.elapsed() >= TTL) {
                entries.pop_front();
            }
            if let Some(entry) = entries.iter().find(|e| e.key == key) {
                entry.value.clone()
            } else {
                if entries.len() == MAX_CARDS {
                    entries.pop_front();
                }
                let value = Arc::new(OnceLock::new());
                entries.push_back(Entry {
                    key,
                    started: Instant::now(),
                    value: value.clone(),
                });
                value
            }
        };
        // Only the two blocking jobs can wait here. Unrelated images encode in parallel.
        let result = cell.get_or_init(encode);
        if result
            .as_ref()
            .is_none_or(|bytes| bytes.capacity() > MAX_CARD_BYTES)
        {
            self.0
                .lock()
                .unwrap()
                .retain(|e| !Arc::ptr_eq(&e.value, &cell));
        }
        result.clone()
    }
}

fn encode(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    if bytes.len() as u64 > MAX_INPUT || image::guess_format(bytes).ok()? != format {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) <= EDGE
        || u64::from(width) * u64::from(height) > PIXELS
        || decoder.total_bytes() > 48 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut card = DynamicImage::from_decoder(decoder)
        .ok()?
        .thumbnail(EDGE, EDGE);
    card.apply_orientation(orientation);
    let mut out = Cursor::new(Vec::new());
    card.write_to(&mut out, format).ok()?;
    let result = out.into_inner();
    (result.len() < bytes.len()).then_some(result)
}
