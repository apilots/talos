//! Manager binds the Worker catalog to authorized Session and Tool invocations.
pub use talos_worker_files::{FileByteStream, FileContent, FilePeerAccess, FileService};
mod tool_images;
pub use tool_images::InvocationFiles;
