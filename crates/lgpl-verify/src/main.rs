mod bundle;
mod pe;
mod policy;
mod runtime;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

fn print_usage() {
    eprintln!(
        "Usage: shear-lgpl-verify <bin_dir> [--fixtures <fixtures_dir>] [--bundle <stage_dir>] [--report <json_path>]"
    );
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(bin_dir) = args.next().map(PathBuf::from) else {
        print_usage();
        return ExitCode::from(2);
    };

    let mut fixtures_dir: Option<PathBuf> = None;
    let mut bundle_dir: Option<PathBuf> = None;
    let mut report_path: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixtures" => {
                let Some(val) = args.next() else {
                    eprintln!("error: --fixtures requires a directory path");
                    return ExitCode::from(2);
                };
                fixtures_dir = Some(PathBuf::from(val));
            }
            "--bundle" => {
                let Some(val) = args.next() else {
                    eprintln!("error: --bundle requires a stage directory path");
                    return ExitCode::from(2);
                };
                bundle_dir = Some(PathBuf::from(val));
            }
            "--report" => {
                let Some(val) = args.next() else {
                    eprintln!("error: --report requires a file path");
                    return ExitCode::from(2);
                };
                report_path = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("error: unrecognized argument {other}");
                print_usage();
                return ExitCode::from(2);
            }
        }
    }

    let report =
        runtime::run_verification(&bin_dir, fixtures_dir.as_deref(), bundle_dir.as_deref());
    let json = report.to_json();

    if let Some(path) = &report_path {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(e) = fs::create_dir_all(parent)
        {
            eprintln!("error creating report directory {}: {e}", parent.display());
            return ExitCode::FAILURE;
        }
        if let Err(e) = fs::write(path, &json) {
            eprintln!("error writing report {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }

    println!("{json}");

    if report.all_gates_passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
