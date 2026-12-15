use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn parse_version_tuple(name: &str) -> Vec<u32> {
    name.split('.')
        .filter_map(|part| part.parse::<u32>().ok())
        .collect()
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };

    for kits_root in [
        Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin"),
        Path::new(r"C:\Program Files\Windows Kits\10\bin"),
    ] {
        let Ok(entries) = fs::read_dir(kits_root) else {
            continue;
        };
        let mut candidates: Vec<(Vec<u32>, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let rc = path.join(arch_dir).join("rc.exe");
                if !rc.is_file() {
                    return None;
                }
                let ver_name = entry.file_name();
                let ver = parse_version_tuple(&ver_name.to_string_lossy());
                Some((ver, rc))
            })
            .collect();

        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, newest)) = candidates.into_iter().next() {
            return Some(newest);
        }
    }

    None
}

fn resolve_git_sha(manifest_dir: &Path) -> String {
    Command::new("git")
        .current_dir(manifest_dir)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=assets/shear.rc");
    println!("cargo:rerun-if-changed=assets/shear.ico");
    println!("cargo:rerun-if-changed=assets/shear.manifest.xml");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    if let Some(repo_root) = manifest_dir.parent().and_then(Path::parent) {
        let git_head = repo_root.join(".git").join("HEAD");
        if git_head.is_file() {
            println!("cargo:rerun-if-changed={}", git_head.display());
        }
    }
    println!(
        "cargo:rustc-env=SHEAR_GIT_SHA={}",
        resolve_git_sha(&manifest_dir)
    );

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let assets_dir = manifest_dir.join("assets");
    let rc_src = assets_dir.join("shear.rc");
    let res_out = out_dir.join("shear.res");

    let rc_exe = find_rc_exe().expect(
        "failed to locate Windows SDK rc.exe on PATH or under Windows Kits\\10\\bin\\*\\x64",
    );

    let status = Command::new(&rc_exe)
        .current_dir(&assets_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_out)
        .arg(&rc_src)
        .status()
        .unwrap_or_else(|e| panic!("failed to execute {}: {e}", rc_exe.display()));
    assert!(
        status.success(),
        "rc.exe failed compiling {} into {}",
        rc_src.display(),
        res_out.display()
    );

    println!("cargo:rustc-link-arg-bin=shear={}", res_out.display());
}
