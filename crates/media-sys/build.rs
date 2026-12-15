use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_media_root(manifest_dir: &Path) -> Option<PathBuf> {
    if env::var("SHEAR_DISABLE_MEDIA_SDK").as_deref() == Ok("1") {
        return None;
    }
    if let Ok(explicit) = env::var("SHEAR_MEDIA_DIR") {
        let p = PathBuf::from(explicit);
        if p.join("include")
            .join("libavformat")
            .join("avformat.h")
            .exists()
        {
            return Some(p);
        }
    }
    let workspace_local = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join(".local-media"))?;
    if workspace_local
        .join("include")
        .join("libavformat")
        .join("avformat.h")
        .exists()
    {
        return Some(workspace_local);
    }
    None
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_ffmpeg_sdk)");
    println!("cargo:rerun-if-env-changed=SHEAR_DISABLE_MEDIA_SDK");
    println!("cargo:rerun-if-env-changed=SHEAR_MEDIA_DIR");
    println!("cargo:rerun-if-changed=csrc/ff_shim.h");
    println!("cargo:rerun-if-changed=csrc/ff_shim.c");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let Some(media_dir) = find_media_root(&manifest_dir) else {
        println!(
            "cargo:warning=shear-media-sys: .local-media FFmpeg SDK not found; building stub FFI (run scripts/build-media-lgpl.sh to enable live FFmpeg linking)"
        );
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let include_dir = media_dir.join("include");
    let lib_dir = media_dir.join("lib");
    let c_src = manifest_dir.join("csrc").join("ff_shim.c");
    let obj_path = out_dir.join("ff_shim.obj");
    let lib_path = out_dir.join("ff_shim.lib");

    let target_features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    let crt_flag = if target_features.split(',').any(|f| f == "crt-static") {
        "/MT"
    } else {
        "/MD"
    };

    let status = Command::new("cl.exe")
        .arg("/nologo")
        .arg("/c")
        .arg("/O2")
        .arg(crt_flag)
        .arg("/W3")
        .arg("/wd4996")
        .arg("/D_CRT_SECURE_NO_WARNINGS")
        .arg(format!("/I{}", include_dir.display()))
        .arg(format!("/I{}", manifest_dir.join("csrc").display()))
        .arg(format!("/Fo{}", obj_path.display()))
        .arg(&c_src)
        .status()
        .expect("failed to execute cl.exe; ensure MSVC build tools are on PATH");
    assert!(status.success(), "cl.exe failed compiling ff_shim.c");

    let lib_status = Command::new("lib.exe")
        .arg("/nologo")
        .arg(format!("/OUT:{}", lib_path.display()))
        .arg(&obj_path)
        .status()
        .expect("failed to execute lib.exe");
    assert!(lib_status.success(), "lib.exe failed archiving ff_shim.lib");

    println!("cargo:rustc-cfg=has_ffmpeg_sdk");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=static=ff_shim");

    for lib in [
        "avformat",
        "avcodec",
        "avfilter",
        "swscale",
        "swresample",
        "avutil",
    ] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }

    // Delay-load all 6 FFmpeg DLLs so Rust can call SetDllDirectoryW(bin_dir) before the
    // Windows loader resolves sibling DLLs, preventing system PATH shadowing.
    println!("cargo:rustc-link-lib=dylib=delayimp");
    println!("cargo:rustc-link-arg=/IGNORE:4199");
    for dll in [
        "avutil-61.dll",
        "avcodec-63.dll",
        "avformat-63.dll",
        "avfilter-12.dll",
        "swscale-10.dll",
        "swresample-7.dll",
    ] {
        println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
    }
}
