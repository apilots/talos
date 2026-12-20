//! Manager binds the Worker catalog to authorized Session and Tool invocations.
pub use talos_worker_files::FileService;
mod tool_images;
pub use tool_images::InvocationFiles;
