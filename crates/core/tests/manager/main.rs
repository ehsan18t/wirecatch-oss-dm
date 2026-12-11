//! End-to-end tests of the download manager against a local HTTP server. Each
//! module covers part of the WP1 acceptance checklist.

mod addons;
mod again;
mod common;
mod fault_kill;
mod file_exists;
mod file_type;
mod ftp;
mod lifecycle;
mod limits;
mod media;
mod media_output;
mod media_support;
mod protocol;
mod proxy;
mod queues;
mod relocate;
mod restart;
mod rules;
mod schedule;
mod settings;
mod settings_file;
mod settle;
mod windows;
