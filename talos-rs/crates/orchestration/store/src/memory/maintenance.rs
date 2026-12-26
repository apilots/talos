//! Source-first, bounded maintenance. No scope lock is held during inference.
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use chrono_tz::Tz;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_memory::{
    DreamMemoryDate, DreamMemoryDayRevision, DreamMemoryDocument, DreamMemoryEntry, MemoryScope,
};

use super::consistency::mark_index_stale;
use super::source::{map_dream_memory_error as domain_error, parse_day, source_date};
use super::store::{load_sources, source_paths, validate_scope_sources};
use super::types::ParsedMemorySource;
use super::{memory_scope_lock_path, MemoryStore};

const MAX_DAYS: usize = 32;
const MAX_ENTRIES: usize = 96;

pub struct DreamMaintenanceBatch {
    scope: MemoryScope,
    dirname: String,
    timezone: Tz,
    days: BTreeMap<DreamMemoryDate, Day>,
    entries: Vec<(DreamMemoryDate, DreamMemoryEntry)>,
    expiry_only: Vec<(DreamMemoryDate, DreamMemoryEntry)>,
}

pub struct DreamMerge {
    pub indices: Vec<usize>,
    /// Absent when the longest-lived input is retained verbatim.
    pub rewrite: Option<(String, String)>,
}

struct Day {
    path: PathBuf,
    revision: DreamMemoryDayRevision,
    document: DreamMemoryDocument,
    changed: bool,
}

fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Dream Memory changed during consolidation.",
    )
}

impl Day {
    async fn read(
        scope: &MemoryScope,
        dirname: &str,
        timezone: Tz,
        date: DreamMemoryDate,
    ) -> TalosResult<Self> {
        let path = scope
            .workspace_root
            .join(dirname)
            .join(format!("{date}.md"));
        let content = talos_fs::read_file(&path).await?.ok_or_else(conflict)?;
        let document = parse_day(&scope.user_id, date, &content, timezone)?;
        Ok(Self {
            path,
            revision: DreamMemoryDayRevision::from_content(Some(&content)),
            document,
            changed: false,
        })
    }

    async fn check(&self) -> TalosResult<()> {
        let current = talos_fs::read_file(&self.path).await?;
        if self.revision != DreamMemoryDayRevision::from_content(current.as_deref()) {
            return Err(conflict());
        }
        Ok(())
    }

    fn replace(&mut self, entry: DreamMemoryEntry) -> TalosResult<()> {
        self.document.replace_entry(entry).map_err(domain_error)?;
        self.changed = true;
        Ok(())
    }

    async fn save(&mut self) -> TalosResult<()> {
        if self.changed {
            self.check().await?;
            let content = self.document.render().map_err(domain_error)?;
            talos_fs::write_file(&self.path, &content).await?;
            self.revision = DreamMemoryDayRevision::from_content(Some(&content));
            self.changed = false;
        }
        Ok(())
    }
}

impl MemoryStore {
    pub async fn maintenance_batch(
        &self,
        scope: &MemoryScope,
        dirname: &str,
        timezone: Tz,
    ) -> TalosResult<DreamMaintenanceBatch> {
        talos_fs::with_file_lock(&memory_scope_lock_path(&scope.workspace_root), || async {
            self.recover_scope_index_unlocked(scope, dirname, timezone)
                .await?;
            let mut entries = Vec::new();
            let mut days = BTreeMap::new();
            let mut pending = HashSet::new();
            for path in source_paths(scope, dirname)?.iter().rev().take(MAX_DAYS) {
                let date = source_date(path.to_str().ok_or_else(conflict)?)?;
                let day = Day::read(scope, dirname, timezone, date).await?;
                // A pending replacement can outlive all active inputs on its day.
                pending.extend(
                    day.document
                        .entries()
                        .iter()
                        .filter_map(DreamMemoryEntry::formation)
                        .filter(|stamp| stamp.pending)
                        .flat_map(|stamp| &stamp.contributors)
                        .map(|origin| origin.fingerprint.clone()),
                );
                let start = entries.len();
                for entry in day.document.entries().iter().rev() {
                    if entry.is_managed().map_err(domain_error)?
                        && entry.formation().is_some_and(|stamp| !stamp.pending)
                    {
                        entries.push((date, entry.clone()));
                        if entries.len() == MAX_ENTRIES {
                            break;
                        }
                    }
                }
                if entries.len() > start {
                    days.insert(date, day);
                }
                if entries.len() == MAX_ENTRIES {
                    break;
                }
            }
            // An interrupted replacement that was edited or archived belongs to
            // the user. Never re-propose its contributors, but still honor expiry.
            let (expiry_only, entries) = entries.into_iter().partition(|(_, entry)| {
                entry
                    .formation()
                    .is_some_and(|stamp| pending.contains(stamp.fingerprint.as_str()))
            });
            Ok(DreamMaintenanceBatch {
                scope: scope.clone(),
                dirname: dirname.to_string(),
                timezone,
                days,
                entries,
                expiry_only,
            })
        })
        .await
    }
}

impl DreamMaintenanceBatch {
    #[must_use]
    pub fn entries(&self) -> &[(DreamMemoryDate, DreamMemoryEntry)] {
        &self.entries
    }

    pub async fn commit(
        mut self,
        store: &MemoryStore,
        now: i64,
        merges: Vec<DreamMerge>,
    ) -> TalosResult<()> {
        let scope = &self.scope;
        talos_fs::with_file_lock(&memory_scope_lock_path(&scope.workspace_root), || async {
            store
                .recover_scope_index_unlocked(scope, &self.dirname, self.timezone)
                .await?;
            let mut used = HashSet::new();
            for (index, (date, entry)) in self.entries.iter().chain(&self.expiry_only).enumerate() {
                if entry
                    .metadata()
                    .durability
                    .expires_at()
                    .is_some_and(|expiry| expiry <= now)
                {
                    self.days
                        .get_mut(date)
                        .ok_or_else(conflict)?
                        .replace(entry.archive().map_err(domain_error)?)?;
                    used.insert(index);
                }
            }
            let expired = used.clone();
            for group in merges {
                if group.indices.iter().any(|index| expired.contains(index)) {
                    continue;
                }
                let inputs = group
                    .indices
                    .iter()
                    .map(|index| {
                        if !used.insert(*index) {
                            return Err(conflict());
                        }
                        self.entries
                            .get(*index)
                            .map(|(date, entry)| (*date, entry))
                            .ok_or_else(conflict)
                    })
                    .collect::<TalosResult<Vec<_>>>()?;
                let rewrite = group
                    .rewrite
                    .as_ref()
                    .map(|(title, body)| (title.as_str(), body.as_str()));
                let (date, replacement) = match DreamMemoryEntry::replacement(&inputs, rewrite) {
                    Ok(value) => value,
                    Err(_) if rewrite.is_some() => continue,
                    Err(error) => return Err(domain_error(error)),
                };
                let day = self.days.get_mut(&date).ok_or_else(conflict)?;
                if day
                    .document
                    .entries()
                    .iter()
                    .any(|entry| entry.memory_id() == replacement.memory_id())
                {
                    continue;
                }
                if rewrite.is_some() {
                    // A model proposal must survive the canonical codec before it
                    // can become a durable instruction to retire other entries.
                    let mut proposed = day.document.clone();
                    if proposed.create_entry(replacement).is_err() {
                        continue;
                    }
                    let Ok(markdown) = proposed.render() else {
                        continue;
                    };
                    let Ok(parsed) = parse_day(&scope.user_id, date, &markdown, self.timezone)
                    else {
                        continue;
                    };
                    if parsed.entries() != proposed.entries() {
                        continue;
                    }
                    day.document = parsed;
                } else {
                    day.document
                        .create_entry(replacement)
                        .map_err(domain_error)?;
                }
                day.changed = true;
            }
            if !self.days.values().any(|day| day.changed) {
                return Ok(());
            }
            for day in self.days.values() {
                day.check().await?;
            }
            // Validate the prospective documents and scope-wide IDs before the first write.
            let mut sources = load_sources(scope, &self.dirname, self.timezone).await?;
            for source in &mut sources {
                if let Some(day) = self.days.get(&source.source_date).filter(|day| day.changed) {
                    *source = super::source::source_from_markdown(
                        &scope.user_id,
                        &source.source_path,
                        &day.document.render().map_err(domain_error)?,
                        self.timezone,
                    )?;
                }
            }
            validate_scope_sources(&sources)?;
            mark_index_stale(&scope.workspace_root).await?;
            for day in self.days.values_mut() {
                day.save().await?;
            }
            // The same recovery routine completes both normal and interrupted commits.
            store
                .rebuild_scope_unlocked(scope, &self.dirname, self.timezone)
                .await
        })
        .await
    }
}

/// The replacement and its exact contributor fingerprints are durable before this runs.
/// Recheck the replacement and each original. Never retire a user edit or follow a path
/// supplied by a document. Finish the intent only after all archive writes are durable.
pub(super) async fn recover_replacements(
    scope: &MemoryScope,
    dirname: &str,
    timezone: Tz,
    sources: &[ParsedMemorySource],
) -> TalosResult<bool> {
    let mut changed = false;
    for source in sources {
        for parsed in &source.records {
            let Some(stamp) = parsed
                .record
                .formation
                .as_ref()
                .filter(|stamp| stamp.pending)
            else {
                continue;
            };
            let mut target = Day::read(scope, dirname, timezone, source.source_date).await?;
            let Some(replacement) = target
                .document
                .entries()
                .iter()
                .find(|entry| entry.memory_id() == &parsed.record.memory_id)
                .cloned()
            else {
                return Err(conflict());
            };
            if replacement.formation() != Some(stamp)
                || !replacement.is_managed().map_err(domain_error)?
            {
                continue;
            }
            for origin in &stamp.contributors {
                let date = DreamMemoryDate::parse(&origin.date).map_err(domain_error)?;
                if !sources.iter().any(|source| source.source_date == date) {
                    continue;
                }
                let mut original = Day::read(scope, dirname, timezone, date).await?;
                let Some(entry) = original
                    .document
                    .entries()
                    .iter()
                    .find(|entry| entry.memory_id().as_str() == origin.memory_id)
                else {
                    continue;
                };
                if !entry.is_managed().map_err(domain_error)?
                    || entry.formation().is_none_or(|original| {
                        original.fingerprint != origin.fingerprint || original.pending
                    })
                    || entry.kind() != replacement.kind()
                    || entry.metadata().project_id != replacement.metadata().project_id
                    || entry.metadata().durability.expires_at()
                        > replacement.metadata().durability.expires_at()
                {
                    continue;
                }
                target.check().await?;
                original.replace(entry.archive().map_err(domain_error)?)?;
                original.save().await?;
                if date == source.source_date {
                    target = original;
                }
            }
            target.replace(replacement.finish_replacement().map_err(domain_error)?)?;
            target.save().await?;
            changed = true;
        }
    }
    Ok(changed)
}
