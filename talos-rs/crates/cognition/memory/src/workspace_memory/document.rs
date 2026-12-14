use std::collections::HashSet;

use chrono::{SecondsFormat, TimeZone, Utc};
use talos_knowledge_format::{
    KnowledgeDocument, KnowledgeDocumentBuilder, KnowledgeEntry, KnowledgeEntryQuery,
    KnowledgeEntryUpdate, KnowledgeFormatError, KnowledgeFormatErrorKind, KnowledgeFormatResult,
    OkfActor, OkfDateTime, OkfDocument, OkfGenerated,
};
use talos_types::MemoryKind;

use super::{
    user_workspace_memory_profile, validate_memory_key, OptionalField, UserWorkspaceMemoryEntry,
    UserWorkspaceMemoryEntryQuery, UserWorkspaceMemoryEntryUpdate, UserWorkspaceMemoryProducer,
    UserWorkspaceMemorySection,
};

/// Typed User Workspace Memory document backed by the shared format engine.
#[derive(Debug, Clone, PartialEq)]
pub struct UserWorkspaceMemoryDocument {
    generated: OkfGenerated,
    document: KnowledgeDocument,
}

impl UserWorkspaceMemoryDocument {
    /// Creates the canonical empty in-memory template.
    pub fn template(producer: UserWorkspaceMemoryProducer) -> KnowledgeFormatResult<Self> {
        let generated = generated(producer)?;
        let profile = user_workspace_memory_profile(generated.clone())?;
        let document = KnowledgeDocument::builder(&profile)
            .create_document()
            .build()?;
        Ok(Self {
            generated,
            document,
        })
    }

    /// Parses and fully validates one canonical User Workspace Memory file.
    pub fn parse(content: &str) -> KnowledgeFormatResult<Self> {
        let parsed = OkfDocument::parse(content)?;
        let generated = parsed.generated().ok_or_else(|| {
            KnowledgeFormatError::new(
                KnowledgeFormatErrorKind::InvalidDocument,
                "User Workspace Memory generated metadata is required",
            )
        })?;
        if generated.by.is_none()
            || generated
                .at
                .as_ref()
                .and_then(talos_knowledge_format::OkfDateTimeValue::parsed)
                .is_none()
        {
            return Err(KnowledgeFormatError::new(
                KnowledgeFormatErrorKind::InvalidDocument,
                "User Workspace Memory generated metadata must be complete",
            ));
        }
        let profile = user_workspace_memory_profile(generated.clone())?;
        let document = KnowledgeDocument::builder(&profile)
            .from_markdown(content)
            .build()?;
        for entry in document.list_entries(KnowledgeEntryQuery::all()) {
            from_knowledge_entry(entry)?;
        }
        Ok(Self {
            generated,
            document,
        })
    }

    /// Creates a new entry and rejects an existing key.
    pub fn create_entry(self, entry: UserWorkspaceMemoryEntry) -> KnowledgeFormatResult<Self> {
        let entry = to_knowledge_entry(entry)?;
        let key = entry.key.clone();
        self.rebuild(Some(key.as_str()), |builder| builder.create_entry(entry))
    }

    /// Applies a field-level update to an existing entry.
    pub fn update_entry(
        self,
        key: &str,
        update: UserWorkspaceMemoryEntryUpdate,
    ) -> KnowledgeFormatResult<Self> {
        validate_memory_key(key, "entry key")?;
        update.validate()?;
        let existing = self.get_entry(key).ok_or_else(|| {
            KnowledgeFormatError::new(
                KnowledgeFormatErrorKind::NotFound,
                format!("User Workspace Memory entry not found: {key}"),
            )
        })?;
        let updated = apply_typed_update(existing, update);
        updated.validate()?;
        let body = entry_body(&updated);
        let generic_update = KnowledgeEntryUpdate::builder()
            .section(updated.section.key())
            .title(updated.title)
            .body(body)
            .build()?;
        self.rebuild(Some(key), |builder| {
            builder.update_entry(key, generic_update)
        })
    }

    /// Creates or completely replaces an entry by stable key.
    pub fn upsert_entry(self, entry: UserWorkspaceMemoryEntry) -> KnowledgeFormatResult<Self> {
        let entry = to_knowledge_entry(entry)?;
        let key = entry.key.clone();
        self.rebuild(Some(key.as_str()), |builder| builder.upsert_entry(entry))
    }

    /// Completely replaces an existing entry.
    pub fn replace_entry(self, entry: UserWorkspaceMemoryEntry) -> KnowledgeFormatResult<Self> {
        let entry = to_knowledge_entry(entry)?;
        let key = entry.key.clone();
        self.rebuild(Some(key.as_str()), |builder| builder.replace_entry(entry))
    }

    /// Idempotently removes an entry.
    pub fn remove_entry(self, key: &str) -> KnowledgeFormatResult<Self> {
        validate_memory_key(key, "entry key")?;
        self.rebuild(None, |builder| builder.remove_entry(key))
    }

    /// Returns one typed entry.
    pub fn get_entry(&self, key: &str) -> Option<UserWorkspaceMemoryEntry> {
        self.document
            .get_entry(key)
            .and_then(|entry| from_knowledge_entry(entry).ok())
    }

    /// Lists typed entries in canonical section and file order.
    pub fn list_entries(
        &self,
        query: UserWorkspaceMemoryEntryQuery,
    ) -> KnowledgeFormatResult<Vec<UserWorkspaceMemoryEntry>> {
        let generic = KnowledgeEntryQuery::builder();
        let generic = match query.section {
            Some(section) => generic.section(section.key()),
            None => generic,
        };
        let generic = match query.key_prefix {
            Some(prefix) => generic.key_prefix(prefix),
            None => generic,
        };
        let generic = match query.limit {
            Some(limit) => generic.limit(limit),
            None => generic,
        };
        self.document
            .list_entries(generic.build()?)
            .into_iter()
            .map(from_knowledge_entry)
            .collect()
    }

    /// Renders canonical OKF Markdown.
    pub fn render(&self) -> KnowledgeFormatResult<String> {
        self.document.render()
    }

    /// Renders the dynamic Prompt projection.
    pub fn prompt_view(&self) -> KnowledgeFormatResult<String> {
        self.document.prompt_view()
    }

    fn rebuild(
        self,
        written_key: Option<&str>,
        operation: impl FnOnce(KnowledgeDocumentBuilder) -> KnowledgeDocumentBuilder,
    ) -> KnowledgeFormatResult<Self> {
        let profile = user_workspace_memory_profile(self.generated.clone())?;
        let current = self.document.render()?;
        let builder = operation(KnowledgeDocument::builder(&profile).from_markdown(current));
        let document = match builder.clone().build() {
            Err(error) if error.kind() == KnowledgeFormatErrorKind::LimitExceeded => {
                let Some(key) = written_key else {
                    return Err(error);
                };
                self.fit_entry_write(builder, key, error)?
            }
            result => result?,
        };
        Ok(Self {
            generated: self.generated,
            document,
        })
    }

    fn fit_entry_write(
        &self,
        mut builder: KnowledgeDocumentBuilder,
        written_key: &str,
        overflow: KnowledgeFormatError,
    ) -> KnowledgeFormatResult<KnowledgeDocument> {
        let mut seen = HashSet::new();
        let mut duplicates = Vec::new();
        let mut finished = Vec::new();
        for entry in self.document.list_entries(KnowledgeEntryQuery::all()) {
            let key = entry.key.as_str();
            // The new/updated entry must survive, and its old value cannot back a duplicate.
            if key == written_key {
                continue;
            }
            if !seen.insert((
                entry.section.as_str(),
                entry.title.as_str(),
                entry.body.as_str(),
            )) {
                duplicates.push(key);
            } else {
                let entry = from_knowledge_entry(entry)?;
                if entry.section == UserWorkspaceMemorySection::ActiveContext
                    && entry.kind == MemoryKind::Task
                    && entry.next.is_none()
                    && entry.apply.is_none()
                    && entry.status.as_deref().is_some_and(|status| {
                        status.eq_ignore_ascii_case("done")
                            || status.eq_ignore_ascii_case("completed")
                            || status == "已完成"
                    })
                {
                    finished.push(key);
                }
            }
        }
        // These are only candidate mutations. The Worker never persists a removal by itself.
        for key in duplicates.into_iter().chain(finished) {
            builder = builder.remove_entry(key);
            match builder.clone().build() {
                Err(error) if error.kind() == KnowledgeFormatErrorKind::LimitExceeded => {}
                result => return result,
            }
        }
        Err(overflow)
    }
}

fn generated(producer: UserWorkspaceMemoryProducer) -> KnowledgeFormatResult<OkfGenerated> {
    let timestamp = Utc
        .timestamp_opt(producer.generated_at(), 0)
        .single()
        .ok_or_else(|| {
            KnowledgeFormatError::new(
                KnowledgeFormatErrorKind::InvalidDocument,
                "User Workspace Memory generated_at is invalid",
            )
        })?;
    let value = timestamp.to_rfc3339_opts(SecondsFormat::Secs, true);
    let at = OkfDateTime::parse(&value).ok_or_else(|| {
        KnowledgeFormatError::new(
            KnowledgeFormatErrorKind::InvalidDocument,
            "User Workspace Memory generated_at cannot be represented as OKF",
        )
    })?;
    Ok(OkfGenerated::new(
        OkfActor::parse(format!("talos-agent/{}", producer.agent_id().as_str())),
        at,
    ))
}

fn to_knowledge_entry(entry: UserWorkspaceMemoryEntry) -> KnowledgeFormatResult<KnowledgeEntry> {
    entry.validate()?;
    let body = entry_body(&entry);
    KnowledgeEntry::builder()
        .key(entry.key)
        .section(entry.section.key())
        .title(entry.title)
        .body(body)
        .build()
}

fn from_knowledge_entry(entry: &KnowledgeEntry) -> KnowledgeFormatResult<UserWorkspaceMemoryEntry> {
    let section = UserWorkspaceMemorySection::parse(entry.section.as_str()).ok_or_else(|| {
        KnowledgeFormatError::new(
            KnowledgeFormatErrorKind::InvalidDocument,
            "unknown User Workspace Memory section",
        )
    })?;
    let fields = parse_fields(entry.body.as_str())?;
    UserWorkspaceMemoryEntry::builder()
        .key(entry.key.as_str())
        .section(section)
        .title(entry.title.clone())
        .kind(parse_kind(required_field(&fields, "Kind")?)?)
        .summary(required_field(&fields, "Summary")?)
        .apply_optional("Why", &fields, UserWorkspaceMemoryEntryBuilderField::Why)
        .apply_optional(
            "Apply",
            &fields,
            UserWorkspaceMemoryEntryBuilderField::Apply,
        )
        .apply_optional(
            "Status",
            &fields,
            UserWorkspaceMemoryEntryBuilderField::Status,
        )
        .apply_optional("Next", &fields, UserWorkspaceMemoryEntryBuilderField::Next)
        .build()
}

trait OptionalBuilderFields {
    fn apply_optional(
        self,
        name: &str,
        fields: &std::collections::BTreeMap<String, String>,
        field: UserWorkspaceMemoryEntryBuilderField,
    ) -> Self;
}

#[derive(Debug, Clone, Copy)]
enum UserWorkspaceMemoryEntryBuilderField {
    Why,
    Apply,
    Status,
    Next,
}

impl OptionalBuilderFields for super::UserWorkspaceMemoryEntryBuilder {
    fn apply_optional(
        self,
        name: &str,
        fields: &std::collections::BTreeMap<String, String>,
        field: UserWorkspaceMemoryEntryBuilderField,
    ) -> Self {
        let Some(value) = fields.get(name) else {
            return self;
        };
        match field {
            UserWorkspaceMemoryEntryBuilderField::Why => self.why(value),
            UserWorkspaceMemoryEntryBuilderField::Apply => self.apply(value),
            UserWorkspaceMemoryEntryBuilderField::Status => self.status(value),
            UserWorkspaceMemoryEntryBuilderField::Next => self.next(value),
        }
    }
}

fn entry_body(entry: &UserWorkspaceMemoryEntry) -> String {
    let mut fields = vec![
        format!("- **Kind:** {}", kind_name(entry.kind)),
        format!("- **Summary:** {}", entry.summary),
    ];
    for (name, value) in [
        ("Why", entry.why.as_ref()),
        ("Apply", entry.apply.as_ref()),
        ("Status", entry.status.as_ref()),
        ("Next", entry.next.as_ref()),
    ] {
        if let Some(value) = value {
            fields.push(format!("- **{name}:** {value}"));
        }
    }
    fields.join("\n")
}

fn parse_fields(body: &str) -> KnowledgeFormatResult<std::collections::BTreeMap<String, String>> {
    let mut fields = std::collections::BTreeMap::new();
    for line in body.lines().filter(|line| !line.trim().is_empty()) {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("- **") else {
            return Err(invalid_body());
        };
        let Some((name, value)) = rest.split_once(":** ") else {
            return Err(invalid_body());
        };
        if value.trim().is_empty() || fields.insert(name.to_string(), value.to_string()).is_some() {
            return Err(invalid_body());
        }
    }
    Ok(fields)
}

fn required_field<'a>(
    fields: &'a std::collections::BTreeMap<String, String>,
    name: &str,
) -> KnowledgeFormatResult<&'a str> {
    fields
        .get(name)
        .map(String::as_str)
        .ok_or_else(invalid_body)
}

fn parse_kind(value: &str) -> KnowledgeFormatResult<MemoryKind> {
    match value {
        "Preference" => Ok(MemoryKind::Preference),
        "Fact" => Ok(MemoryKind::Fact),
        "Decision" => Ok(MemoryKind::Decision),
        "Task" => Ok(MemoryKind::Task),
        "Episode" => Ok(MemoryKind::Episode),
        _ => Err(invalid_body()),
    }
}

const fn kind_name(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::Preference => "Preference",
        MemoryKind::Fact => "Fact",
        MemoryKind::Decision => "Decision",
        MemoryKind::Task => "Task",
        MemoryKind::Episode => "Episode",
    }
}

fn apply_typed_update(
    mut entry: UserWorkspaceMemoryEntry,
    update: UserWorkspaceMemoryEntryUpdate,
) -> UserWorkspaceMemoryEntry {
    if let Some(value) = update.section {
        entry.section = value;
    }
    if let Some(value) = update.title {
        entry.title = value;
    }
    if let Some(value) = update.kind {
        entry.kind = value;
    }
    if let Some(value) = update.summary {
        entry.summary = value;
    }
    apply_optional_field(&mut entry.why, update.why);
    apply_optional_field(&mut entry.apply, update.apply);
    apply_optional_field(&mut entry.status, update.status);
    apply_optional_field(&mut entry.next, update.next);
    entry
}

fn apply_optional_field(target: &mut Option<String>, update: OptionalField<String>) {
    match update {
        OptionalField::Unchanged => {}
        OptionalField::Set(value) => *target = Some(value),
        OptionalField::Clear => *target = None,
    }
}

fn invalid_body() -> KnowledgeFormatError {
    KnowledgeFormatError::new(
        KnowledgeFormatErrorKind::InvalidDocument,
        "invalid User Workspace Memory entry body",
    )
}
