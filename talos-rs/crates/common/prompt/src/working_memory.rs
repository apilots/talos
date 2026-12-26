use serde::{Deserialize, Serialize};

/// Bounded structured working memory persisted alongside a session summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionWorkingMemory {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_request: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_progress: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_done: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promised: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_next_action: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hard_facts: Vec<String>,
}

impl SessionWorkingMemory {
    pub const MAX_SCALAR_CHARS: usize = 320;
    pub const MAX_LIST_ITEMS: usize = 8;
    pub const MAX_ITEM_CHARS: usize = 200;

    pub fn is_empty(&self) -> bool {
        self.original_request.is_none()
            && self.done.is_empty()
            && self.in_progress.is_empty()
            && self.not_done.is_empty()
            && self.promised.is_empty()
            && self.waiting_on.is_empty()
            && self.first_next_action.is_none()
            && self.hard_facts.is_empty()
    }

    /// Renders the structured working-memory anchor block used in prompt summaries.
    pub fn render_anchor_block(&self) -> String {
        let mut lines = vec![
            "## Working Memory Anchor".to_string(),
            "Resumable multi-turn context across Turns (Turn completion does not imply the overarching user task is finished). Latest user instructions, explicit cancellation, `/clear`, or objective revision always override stale entries.".to_string(),
        ];
        if let Some(original_request) = self.original_request.as_deref() {
            lines.push(format!("- original_request: {original_request}"));
        }
        for (label, items) in [
            ("done", &self.done),
            ("in_progress", &self.in_progress),
            ("not_done", &self.not_done),
            ("promised", &self.promised),
            ("waiting_on", &self.waiting_on),
        ] {
            if items.is_empty() {
                continue;
            }
            lines.push(format!("- {label}:"));
            for item in items {
                lines.push(format!("  - {item}"));
            }
        }
        if let Some(first_next_action) = self.first_next_action.as_deref() {
            lines.push(format!("- first_next_action: {first_next_action}"));
        }
        if !self.hard_facts.is_empty() {
            lines.push("- hard_facts:".to_string());
            for fact in &self.hard_facts {
                lines.push(format!("  - {fact}"));
            }
        }
        lines.join("\n")
    }

    /// Fits a normalized copy within `max_chars` of rendered anchor text,
    /// preserving `original_request` and `first_next_action` at highest priority.
    pub fn fit_to_char_budget(&self, max_chars: usize) -> Option<Self> {
        if max_chars == 0 {
            return None;
        }
        let mut fitted = self.clone().normalized()?;
        if fitted.render_anchor_block().chars().count() <= max_chars {
            return Some(fitted);
        }

        // Trim lower-priority list fields first while preserving goal and next action.
        let list_extractors: [fn(&mut Self) -> &mut Vec<String>; 6] = [
            |wm| &mut wm.done,
            |wm| &mut wm.waiting_on,
            |wm| &mut wm.promised,
            |wm| &mut wm.hard_facts,
            |wm| &mut wm.in_progress,
            |wm| &mut wm.not_done,
        ];
        for list_mut in list_extractors {
            while !list_mut(&mut fitted).is_empty()
                && fitted.render_anchor_block().chars().count() > max_chars
            {
                list_mut(&mut fitted).pop();
            }
            if fitted.render_anchor_block().chars().count() <= max_chars {
                return (!fitted.is_empty()).then_some(fitted);
            }
        }

        // If still over budget, shrink `first_next_action`, then `original_request`.
        shrink_scalar_to_budget(&mut fitted, |wm| &mut wm.first_next_action, max_chars);
        shrink_scalar_to_budget(&mut fitted, |wm| &mut wm.original_request, max_chars);
        (!fitted.is_empty() && fitted.render_anchor_block().chars().count() <= max_chars)
            .then_some(fitted)
    }

    /// Trims, deduplicates, and bounds all fields to prevent prompt bloat.
    /// Returns `None` when no non-empty working memory remains.
    pub fn normalized(self) -> Option<Self> {
        let normalized = Self {
            original_request: self
                .original_request
                .and_then(|value| normalize_working_memory_text(&value, Self::MAX_SCALAR_CHARS)),
            done: normalize_working_memory_list(self.done),
            in_progress: normalize_working_memory_list(self.in_progress),
            not_done: normalize_working_memory_list(self.not_done),
            promised: normalize_working_memory_list(self.promised),
            waiting_on: normalize_working_memory_list(self.waiting_on),
            first_next_action: self
                .first_next_action
                .and_then(|value| normalize_working_memory_text(&value, Self::MAX_SCALAR_CHARS)),
            hard_facts: normalize_working_memory_list(self.hard_facts),
        };
        (!normalized.is_empty()).then_some(normalized)
    }
}

fn shrink_scalar_to_budget(
    wm: &mut SessionWorkingMemory,
    field: fn(&mut SessionWorkingMemory) -> &mut Option<String>,
    max_chars: usize,
) {
    let current_len = wm.render_anchor_block().chars().count();
    if current_len <= max_chars {
        return;
    }
    let Some(value) = field(wm).as_ref() else {
        return;
    };
    let overflow = current_len - max_chars;
    let value_len = value.chars().count();
    if value_len <= overflow + 3 {
        *field(wm) = None;
    } else {
        let target_len = value_len - overflow;
        *field(wm) = normalize_working_memory_text(value, target_len);
    }
}

fn normalize_working_memory_text(value: &str, max_chars: usize) -> Option<String> {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= max_chars {
        return Some(collapsed);
    }
    if max_chars <= 3 {
        return Some(collapsed.chars().take(max_chars).collect());
    }
    let prefix = collapsed.chars().take(max_chars - 3).collect::<String>();
    Some(format!("{prefix}..."))
}

fn normalize_working_memory_list(items: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::with_capacity(items.len().min(SessionWorkingMemory::MAX_LIST_ITEMS));
    for item in items {
        let Some(entry) =
            normalize_working_memory_text(&item, SessionWorkingMemory::MAX_ITEM_CHARS)
        else {
            continue;
        };
        if normalized.iter().any(|existing| existing == &entry) {
            continue;
        }
        normalized.push(entry);
        if normalized.len() == SessionWorkingMemory::MAX_LIST_ITEMS {
            break;
        }
    }
    normalized
}
