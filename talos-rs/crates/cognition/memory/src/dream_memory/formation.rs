//! A generated block is eligible for maintenance only while its content is unchanged.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::entry_codec::render_entry_body;
use super::{
    DreamMemoryDate, DreamMemoryEntry, DreamMemoryError, DreamMemoryErrorKind,
    DreamMemoryProvenance, DreamMemoryResult, MemoryId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryContribution {
    pub date: String,
    pub memory_id: String,
    pub fingerprint: String,
}

/// The replacement block itself is the durable intent to retire its inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationStamp {
    pub fingerprint: String,
    pub contributors: Vec<MemoryContribution>,
    pub pending: bool,
}

fn invalid() -> DreamMemoryError {
    DreamMemoryError::new(
        DreamMemoryErrorKind::InvalidDocument,
        "invalid Dream Memory formation",
    )
}

fn fingerprint_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

impl FormationStamp {
    pub fn parse(value: &str) -> DreamMemoryResult<Self> {
        let stamp: Self = serde_json::from_str(value).map_err(|_| invalid())?;
        if !fingerprint_valid(&stamp.fingerprint)
            || stamp.contributors.len() > 8
            || stamp.contributors.len() == 1
            || (stamp.pending && stamp.contributors.is_empty())
        {
            return Err(invalid());
        }
        for (index, origin) in stamp.contributors.iter().enumerate() {
            MemoryId::parse(origin.memory_id.clone())?;
            if DreamMemoryDate::parse(&origin.date)?.to_string() != origin.date
                || !fingerprint_valid(&origin.fingerprint)
                || stamp.contributors[..index]
                    .iter()
                    .any(|other| other.memory_id == origin.memory_id)
            {
                return Err(invalid());
            }
        }
        Ok(stamp)
    }

    pub fn encode(&self) -> DreamMemoryResult<String> {
        serde_json::to_string(self).map_err(|_| invalid())
    }
}

impl DreamMemoryEntry {
    #[must_use]
    pub fn formation(&self) -> Option<&FormationStamp> {
        self.formation.as_ref()
    }

    fn fingerprint(
        &self,
        contributors: &[MemoryContribution],
        pending: bool,
    ) -> DreamMemoryResult<String> {
        let mut content = self.clone();
        content.formation = None;
        let data = serde_json::to_vec(&(
            self.memory_id().as_str(),
            self.title(),
            render_entry_body(&content)?,
            contributors,
            pending,
        ))
        .map_err(|_| invalid())?;
        Ok(format!("{:x}", Sha256::digest(data)))
    }

    pub(super) fn stamped(
        mut self,
        contributors: Vec<MemoryContribution>,
        pending: bool,
    ) -> DreamMemoryResult<Self> {
        self.formation = Some(FormationStamp {
            fingerprint: self.fingerprint(&contributors, pending)?,
            contributors,
            pending,
        });
        Ok(self)
    }

    pub fn is_managed(&self) -> DreamMemoryResult<bool> {
        let Some(stamp) = self.formation() else {
            return Ok(false);
        };
        Ok(!self.metadata().archived
            && self.metadata().durability.expires_at().is_some()
            && matches!(self.provenance(), DreamMemoryProvenance::Generated { .. })
            && stamp.fingerprint == self.fingerprint(&stamp.contributors, stamp.pending)?)
    }

    pub fn archive(&self) -> DreamMemoryResult<Self> {
        if !self.is_managed()? {
            return Err(invalid());
        }
        let mut archived = self.clone();
        archived.metadata.as_mut().ok_or_else(invalid)?.archived = true;
        // Retain provenance. A manual restoration must not quietly re-enable maintenance.
        archived.stamped(
            self.formation().ok_or_else(invalid)?.contributors.clone(),
            false,
        )
    }

    pub fn finish_replacement(&self) -> DreamMemoryResult<Self> {
        let stamp = self.formation().ok_or_else(invalid)?;
        if !stamp.pending || !self.is_managed()? {
            return Err(invalid());
        }
        self.clone().stamped(stamp.contributors.clone(), false)
    }

    /// Keep the longest-lived source verbatim unless all contributors expire together.
    pub fn replacement(
        sources: &[(DreamMemoryDate, &Self)],
        rewrite: Option<(&str, &str)>,
    ) -> DreamMemoryResult<(DreamMemoryDate, Self)> {
        if !(2..=8).contains(&sources.len()) || sources.iter().all(|(day, _)| *day == sources[0].0)
        {
            return Err(invalid());
        }
        let &(date, anchor) = sources
            .iter()
            .max_by_key(|(_, entry)| {
                (
                    entry.metadata().durability.expires_at(),
                    entry.occurred_at(),
                )
            })
            .ok_or_else(invalid)?;
        let mut contributors = Vec::new();
        for (day, entry) in sources {
            if !entry.is_managed()?
                || entry.formation().is_none_or(|stamp| stamp.pending)
                || matches!(
                    entry.kind(),
                    talos_types::MemoryKind::Task | talos_types::MemoryKind::Episode
                )
                || entry.metadata().project_id != anchor.metadata().project_id
                || entry.kind() != anchor.kind()
                || (rewrite.is_some()
                    && entry.metadata().durability != anchor.metadata().durability)
            {
                return Err(invalid());
            }
            contributors.push(MemoryContribution {
                date: day.to_string(),
                memory_id: entry.memory_id().as_str().to_string(),
                fingerprint: entry.formation().ok_or_else(invalid)?.fingerprint.clone(),
            });
        }
        contributors.sort_by(|a, b| a.memory_id.cmp(&b.memory_id));
        if contributors
            .windows(2)
            .any(|pair| pair[0].memory_id == pair[1].memory_id)
        {
            return Err(invalid());
        }
        let key = serde_json::to_vec(&contributors).map_err(|_| invalid())?;
        let digest = format!("{:x}", Sha256::digest(key));
        let (title, body) = rewrite.unwrap_or((anchor.title(), anchor.body()));
        let entry = Self::builder()
            .memory_id(MemoryId::parse(format!("mem_{}", &digest[..32]))?)
            .title(title)
            .body(body)
            .occurred_at(anchor.occurred_at())
            .kind(anchor.kind())
            .importance(anchor.importance())
            .metadata(anchor.metadata().clone())
            .provenance(anchor.provenance().clone())
            .build()?
            .stamped(contributors, true)?;
        Ok((date, entry))
    }
}
