mod service;
mod types;
mod user_workspace;

pub use service::MemoryService;
pub use user_workspace::UserWorkspaceMemoryService;

#[cfg(test)]
mod user_workspace_tests;

// Character trigrams work for text without word separators as well.
fn trigrams(text: &str) -> std::collections::HashSet<[char; 3]> {
    let chars: Vec<_> = text.to_lowercase().chars().collect();
    chars.windows(3).map(|w| [w[0], w[1], w[2]]).collect()
}

fn similar(
    a: &std::collections::HashSet<[char; 3]>,
    b: &std::collections::HashSet<[char; 3]>,
) -> bool {
    !a.is_empty() && !b.is_empty() && 4 * a.intersection(b).count() >= a.len() + b.len()
}

/// Cache explicit skips by scope and content so later pairs can progress.
#[derive(Default)]
struct ReviewedPairs(
    std::sync::Mutex<std::collections::VecDeque<(talos_memory::MemoryScope, [String; 2])>>,
);

impl ReviewedPairs {
    fn select<T>(
        &self,
        scope: &talos_memory::MemoryScope,
        select: impl FnOnce(&std::collections::HashSet<[&str; 2]>) -> T,
    ) -> T {
        let reviewed = self.0.lock().expect("Memory pair history");
        let seen = reviewed
            .iter()
            .filter(|(owner, _)| owner == scope)
            .map(|(_, pair)| pair.each_ref().map(String::as_str))
            .collect();
        select(&seen)
    }

    fn remember<'a>(
        &self,
        scope: &talos_memory::MemoryScope,
        pairs: impl Iterator<Item = [&'a str; 2]>,
    ) {
        let mut reviewed = self.0.lock().expect("Memory pair history");
        for pair in pairs {
            reviewed.push_front((scope.clone(), pair.map(str::to_owned)));
        }
        reviewed.truncate(1024);
    }
}
