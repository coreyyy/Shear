use std::fs;
use std::path::Path;

use crate::pe::parse_pe64_imports;

pub const REQUIRED_BUNDLE_BINARIES: [&str; 2] = ["shear.exe", "shear_shell_ext.dll"];

struct RequiredLicenseSpec {
    label: &'static str,
    candidate_files: &'static [&'static str],
    required_snippets: &'static [&'static str],
}

const REQUIRED_LICENSES: &[RequiredLicenseSpec] = &[
    RequiredLicenseSpec {
        label: "LGPL-2.1 (LICENSE-ffmpeg-LGPLv2.1.txt or LICENSE-mpv-LGPLv2.1.txt)",
        candidate_files: &["LICENSE-ffmpeg-LGPLv2.1.txt", "LICENSE-mpv-LGPLv2.1.txt"],
        required_snippets: &["GNU LESSER GENERAL PUBLIC LICENSE", "Version 2.1"],
    },
    RequiredLicenseSpec {
        label: "LGPL-3.0 (LICENSE-LGPLv3.txt)",
        candidate_files: &["LICENSE-LGPLv3.txt"],
        required_snippets: &["GNU LESSER GENERAL PUBLIC LICENSE", "Version 3"],
    },
    RequiredLicenseSpec {
        label: "GPL-3.0 (LICENSE-GPLv3.txt)",
        candidate_files: &["LICENSE-GPLv3.txt"],
        required_snippets: &["GNU GENERAL PUBLIC LICENSE", "Version 3"],
    },
    RequiredLicenseSpec {
        label: "FreeType FTL (LICENSE-freetype-FTL.txt)",
        candidate_files: &["LICENSE-freetype-FTL.txt"],
        required_snippets: &["The FreeType Project LICENSE"],
    },
    RequiredLicenseSpec {
        label: "SIL OFL-1.1 (LICENSE-geist-OFL-1.1.txt)",
        candidate_files: &["LICENSE-geist-OFL-1.1.txt"],
        required_snippets: &["SIL OPEN FONT LICENSE Version 1.1"],
    },
    RequiredLicenseSpec {
        label: "ISC (LICENSE-lucide-ISC.txt)",
        candidate_files: &["LICENSE-lucide-ISC.txt"],
        required_snippets: &["ISC License"],
    },
    RequiredLicenseSpec {
        label: "Apache-2.0 (LICENSE-gpui-Apache2.txt or LICENSE-shaderc-Apache2.txt)",
        candidate_files: &["LICENSE-gpui-Apache2.txt", "LICENSE-shaderc-Apache2.txt"],
        required_snippets: &["Apache License", "Version 2.0"],
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleLicenseCheck {
    pub licenses_dir: String,
    pub missing_requirements: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleBinaryCrtAudit {
    pub binary_name: String,
    pub forbidden_crt_imports: Vec<String>,
    pub error: Option<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleCrtCheck {
    pub binaries: Vec<BundleBinaryCrtAudit>,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAudit {
    pub stage_dir: String,
    pub licenses: BundleLicenseCheck,
    pub crt: BundleCrtCheck,
}

pub fn is_forbidden_crt_import(dll_name: &str) -> bool {
    let lower = dll_name.to_ascii_lowercase();
    lower.starts_with("vcruntime140") || lower.starts_with("msvcp140")
}

pub fn verify_bundle_licenses(stage_dir: &Path) -> BundleLicenseCheck {
    let licenses_dir = stage_dir.join("licenses");
    if !licenses_dir.is_dir() {
        return BundleLicenseCheck {
            licenses_dir: licenses_dir.display().to_string(),
            missing_requirements: vec!["licenses directory does not exist".to_owned()],
            passed: false,
        };
    }

    let mut missing_requirements = Vec::new();
    for spec in REQUIRED_LICENSES {
        let satisfied = spec.candidate_files.iter().any(|file_name| {
            let path = licenses_dir.join(file_name);
            let Ok(text) = fs::read_to_string(&path) else {
                return false;
            };
            spec.required_snippets
                .iter()
                .all(|snippet| text.contains(snippet))
        });
        if !satisfied {
            missing_requirements.push(spec.label.to_owned());
        }
    }

    let passed = missing_requirements.is_empty();
    BundleLicenseCheck {
        licenses_dir: licenses_dir.display().to_string(),
        missing_requirements,
        passed,
    }
}

pub fn verify_bundle_crt(stage_dir: &Path) -> BundleCrtCheck {
    let mut binaries = Vec::with_capacity(REQUIRED_BUNDLE_BINARIES.len());

    for binary in REQUIRED_BUNDLE_BINARIES {
        let path = stage_dir.join(binary);
        match fs::read(&path) {
            Ok(bytes) => match parse_pe64_imports(&bytes) {
                Ok(imports) => {
                    let forbidden_crt_imports: Vec<String> = imports
                        .into_iter()
                        .filter(|imp| is_forbidden_crt_import(imp))
                        .collect();
                    let passed = forbidden_crt_imports.is_empty();
                    binaries.push(BundleBinaryCrtAudit {
                        binary_name: binary.to_owned(),
                        forbidden_crt_imports,
                        error: None,
                        passed,
                    });
                }
                Err(err) => {
                    binaries.push(BundleBinaryCrtAudit {
                        binary_name: binary.to_owned(),
                        forbidden_crt_imports: Vec::new(),
                        error: Some(format!("PE parse error: {err}")),
                        passed: false,
                    });
                }
            },
            Err(err) => {
                binaries.push(BundleBinaryCrtAudit {
                    binary_name: binary.to_owned(),
                    forbidden_crt_imports: Vec::new(),
                    error: Some(format!("failed to read {}: {err}", path.display())),
                    passed: false,
                });
            }
        }
    }

    let passed = !binaries.is_empty() && binaries.iter().all(|b| b.passed);
    BundleCrtCheck { binaries, passed }
}

pub fn verify_bundle(stage_dir: &Path) -> BundleAudit {
    BundleAudit {
        stage_dir: stage_dir.display().to_string(),
        licenses: verify_bundle_licenses(stage_dir),
        crt: verify_bundle_crt(stage_dir),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::pe::build_minimal_pe64_with_imports;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_bundle_dir(tag: &str) -> PathBuf {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "shear_lgpl_verify_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp bundle dir");
        dir
    }

    fn write_all_valid_licenses(stage_dir: &Path) {
        let lic = stage_dir.join("licenses");
        fs::create_dir_all(&lic).expect("create licenses dir");
        fs::write(
            lic.join("LICENSE-ffmpeg-LGPLv2.1.txt"),
            "GNU LESSER GENERAL PUBLIC LICENSE\nVersion 2.1, February 1999\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-LGPLv3.txt"),
            "GNU LESSER GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-GPLv3.txt"),
            "GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-freetype-FTL.txt"),
            "The FreeType Project LICENSE\n2006-Jan-27\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-geist-OFL-1.1.txt"),
            "SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-lucide-ISC.txt"),
            "ISC License\nCopyright (c) 2026 Lucide Icons and Contributors\n",
        )
        .unwrap();
        fs::write(
            lic.join("LICENSE-gpui-Apache2.txt"),
            "Apache License\nVersion 2.0, January 2004\n",
        )
        .unwrap();
    }

    #[test]
    fn accepts_complete_license_directory() {
        let dir = temp_bundle_dir("valid_licenses");
        write_all_valid_licenses(&dir);

        let check = verify_bundle_licenses(&dir);
        assert!(
            check.passed,
            "unexpected missing licenses: {:?}",
            check.missing_requirements
        );
        assert!(check.missing_requirements.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_gplv3_even_if_mentioned_in_bsd_file() {
        let dir = temp_bundle_dir("missing_gplv3");
        write_all_valid_licenses(&dir);
        fs::remove_file(dir.join("licenses").join("LICENSE-GPLv3.txt")).unwrap();
        fs::write(
            dir.join("licenses").join("LICENSE-glslang-BSD.txt"),
            "BSD notice mentioning GNU GENERAL PUBLIC LICENSE Version 3 in prose.\n",
        )
        .unwrap();

        let check = verify_bundle_licenses(&dir);
        assert!(!check.passed);
        assert_eq!(
            check.missing_requirements,
            vec!["GPL-3.0 (LICENSE-GPLv3.txt)"]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_licenses_directory() {
        let dir = temp_bundle_dir("no_licenses_dir");
        let check = verify_bundle_licenses(&dir);
        assert!(!check.passed);
        assert_eq!(
            check.missing_requirements,
            vec!["licenses directory does not exist"]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_vcruntime140_and_msvcp140_imports() {
        let dir = temp_bundle_dir("bad_crt");
        let bad_exe = build_minimal_pe64_with_imports(&[
            "KERNEL32.dll",
            "VCRUNTIME140.dll",
            "VCRUNTIME140_1.dll",
        ]);
        let bad_dll = build_minimal_pe64_with_imports(&["KERNEL32.dll", "MSVCP140.dll"]);
        fs::write(dir.join("shear.exe"), bad_exe).unwrap();
        fs::write(dir.join("shear_shell_ext.dll"), bad_dll).unwrap();

        let check = verify_bundle_crt(&dir);
        assert!(!check.passed);
        assert_eq!(check.binaries.len(), 2);
        assert!(!check.binaries[0].passed);
        assert_eq!(
            check.binaries[0].forbidden_crt_imports,
            vec!["vcruntime140.dll", "vcruntime140_1.dll"]
        );
        assert!(!check.binaries[1].passed);
        assert_eq!(
            check.binaries[1].forbidden_crt_imports,
            vec!["msvcp140.dll"]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn accepts_clean_static_crt_pe_imports() {
        let dir = temp_bundle_dir("clean_crt");
        let clean_exe = build_minimal_pe64_with_imports(&[
            "KERNEL32.dll",
            "USER32.dll",
            "D3D11.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
        ]);
        let clean_dll = build_minimal_pe64_with_imports(&[
            "KERNEL32.dll",
            "OLE32.dll",
            "SHELL32.dll",
            "api-ms-win-crt-heap-l1-1-0.dll",
        ]);
        fs::write(dir.join("shear.exe"), clean_exe).unwrap();
        fs::write(dir.join("shear_shell_ext.dll"), clean_dll).unwrap();

        let check = verify_bundle_crt(&dir);
        assert!(check.passed);
        assert!(check.binaries.iter().all(|b| b.passed && b.error.is_none()));

        let _ = fs::remove_dir_all(&dir);
    }
}
