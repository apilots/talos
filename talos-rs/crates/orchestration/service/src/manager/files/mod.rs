//! Manager binds the local file catalog to authorized Session and Tool invocations.
pub use talos_files::FileService;
mod tool_images;
pub use tool_images::InvocationFiles;
