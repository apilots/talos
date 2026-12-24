mod facade;
mod service;
mod types;

pub(crate) use service::ProjectService;

#[cfg(test)]
mod lifecycle_tests;
