#![cfg(target_os = "linux")]

#[path = "../support/mod.rs"]
mod support;

mod app;
mod batch;
mod crash;
mod full;
mod gate;
mod off_thread;
mod routes;
mod traced;

type TestResult = Result<(), Box<dyn std::error::Error>>;
