//! Owner-scoped display data only. Never consult this cache for admission,
//! authentication, routing or lease operations.
use crate::{ConnectionsStore, StoredNode};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use talos_error::TalosResult;
use tokio::sync::OnceCell;

pub(super) const PAGE_SIZE: usize = 20;
const OWNERS: usize = 512;
const TTL: Duration = Duration::from_secs(12);
type Page = (Vec<StoredNode>, Option<(i64, String)>, u64);

#[derive(Default)]
pub(super) struct DirectoryCache(Mutex<HashMap<String, Arc<Entry>>>);

struct Entry {
    started: Instant,
    page: OnceCell<Page>,
}

impl DirectoryCache {
    fn entry(&self, owner: &str) -> Arc<Entry> {
        let mut pages = self.0.lock().unwrap();
        if let Some(entry) = pages.get(owner).filter(|e| e.started.elapsed() < TTL) {
            return entry.clone();
        }
        if pages.len() >= OWNERS {
            pages.retain(|_, e| e.started.elapsed() < TTL);
            if pages.len() >= OWNERS {
                if let Some(key) = pages.keys().next().cloned() {
                    pages.remove(&key);
                }
            }
        }
        let entry = Arc::new(Entry {
            started: Instant::now(),
            page: OnceCell::new(),
        });
        pages.insert(owner.to_owned(), entry.clone());
        entry
    }

    pub(super) async fn first(&self, store: &ConnectionsStore, owner: &str) -> TalosResult<Page> {
        let entry = self.entry(owner);
        // A concurrent mutation detaches this cell. A late result can only
        // serve reads that started before invalidation, never reinsert itself.
        let page = entry
            .page
            .get_or_try_init(|| async {
                let mut page = store.list_owner_nodes(owner, None, None, PAGE_SIZE).await?;
                for node in &mut page.0 {
                    node.credential_hash = None;
                }
                if page.0.is_empty() || !fits(&page.0) {
                    let mut pages = self.0.lock().unwrap();
                    if pages.get(owner).is_some_and(|e| Arc::ptr_eq(e, &entry)) {
                        pages.remove(owner);
                    }
                }
                Ok::<_, talos_error::TalosError>(page)
            })
            .await?;
        Ok(page.clone())
    }

    pub(super) fn detail(&self, owner: &str, id: &str) -> Option<StoredNode> {
        let entry = self.0.lock().unwrap().get(owner)?.clone();
        if entry.started.elapsed() >= TTL {
            return None;
        }
        entry
            .page
            .get()?
            .0
            .iter()
            .find(|node| node.node_id == id)
            .cloned()
    }

    pub(super) fn changing<'a>(&'a self, owner: &'a str) -> Change<'a> {
        self.0.lock().unwrap().remove(owner);
        Change { cache: self, owner }
    }
}

// Bound variable-size metadata independently of the fixed row and owner limits.
fn fits(nodes: &[StoredNode]) -> bool {
    let mut size = 0;
    for node in nodes {
        size += node.owner_user_id.len() + node.node_id.len() + node.display_name.len();
        if let Some(info) = &node.system_info {
            let Ok(bytes) = serde_json::to_vec(info) else {
                return false;
            };
            size += bytes.len();
        }
        if size > 64 * 1024 {
            return false;
        }
    }
    true
}

pub(super) struct Change<'a> {
    cache: &'a DirectoryCache,
    owner: &'a str,
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.cache.0.lock().unwrap().remove(self.owner);
    }
}
