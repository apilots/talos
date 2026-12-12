use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FsConfig {
    pub directory_picker: DirectoryPickerConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectoryPickerConfig {
    pub enabled: bool,
    pub root: DirectoryPickerRoot,
    pub show_hidden: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryPickerRoot {
    #[default]
    Home,
}

impl Default for DirectoryPickerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            root: DirectoryPickerRoot::default(),
            show_hidden: true,
        }
    }
}
