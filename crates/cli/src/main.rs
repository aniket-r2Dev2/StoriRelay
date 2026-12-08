#![forbid(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;
use storirelay_core::planner::plan_local;

fn help() {
    println!(
        "StoriRelay {} (development preview)",
        env!("CARGO_PKG_VERSION")
    );
    println!("Usage: storirelay plan <source-directory> <destination-directory>");
    println!("Read-only planning; no file copies or cloud authentication.");
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => {
            help();
            ExitCode::SUCCESS
        }
        [flag] if flag == "--help" || flag == "-h" => {
            help();
            ExitCode::SUCCESS
        }
        [command, source, destination] if command == "plan" => {
            match plan_local(Path::new(source), Path::new(destination)) {
                Ok(plan) => {
                    println!("Files: {}", plan.files);
                    println!("Directories: {}", plan.directories);
                    println!("Bytes: {}", plan.bytes);
                    println!("Dry run only. No files copied or changed.");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("Planning stopped: {error:?}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            help();
            ExitCode::from(2)
        }
    }
}
