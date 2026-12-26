//! Managed files, tool images, file gateway, and ephemeral file previews.
pub(crate) mod gateway;
pub(crate) mod preview;
mod tool_images;

pub use gateway::FileGateway;
pub use talos_files::FileService;
pub use tool_images::InvocationFiles;

#[cfg(test)]
mod preview_tests;
