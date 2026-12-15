pub const EXPECTED_FFMPEG_LICENSE: &str = "LGPL version 2.1 or later";

const FORBIDDEN_FFMPEG_FLAGS: &[&str] = &[
    "--enable-gpl",
    "--enable-version3",
    "--enable-nonfree",
    "--enable-libx264",
    "--enable-libx265",
    "--enable-libxvid",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegLicenseCheck {
    pub dll_name: String,
    pub license: String,
    pub forbidden_flags_found: Vec<String>,
    pub passed: bool,
}

pub fn check_ffmpeg_license(
    dll_name: &str,
    license: &str,
    configuration: &str,
) -> FfmpegLicenseCheck {
    let forbidden_flags_found: Vec<String> = FORBIDDEN_FFMPEG_FLAGS
        .iter()
        .filter(|flag| configuration.split_whitespace().any(|tok| tok == **flag))
        .map(|s| (*s).to_owned())
        .collect();
    let passed = license == EXPECTED_FFMPEG_LICENSE && forbidden_flags_found.is_empty();
    FfmpegLicenseCheck {
        dll_name: dll_name.to_owned(),
        license: license.to_owned(),
        forbidden_flags_found,
        passed,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MpvConfigCheck {
    pub mpv_version: String,
    pub client_api_version: u64,
    pub has_gpl_false: bool,
    pub has_gpl_true: bool,
    pub passed: bool,
}

pub fn check_mpv_config(
    mpv_version: &str,
    client_api_version: u64,
    mpv_configuration: &str,
) -> MpvConfigCheck {
    let tokens: Vec<&str> = mpv_configuration.split_whitespace().collect();
    let has_gpl_false = tokens.contains(&"-Dgpl=false");
    let has_gpl_true = tokens.contains(&"-Dgpl=true");
    let major = client_api_version >> 16;
    let passed = major >= 2 && has_gpl_false && !has_gpl_true && !mpv_version.is_empty();
    MpvConfigCheck {
        mpv_version: mpv_version.to_owned(),
        client_api_version,
        has_gpl_false,
        has_gpl_true,
        passed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_clean_lgpl21_ffmpeg_configuration() {
        let res = check_ffmpeg_license(
            "avcodec-63.dll",
            "LGPL version 2.1 or later",
            "--enable-shared --disable-gpl --disable-version3 --disable-nonfree --enable-d3d11va",
        );
        assert!(res.passed);
        assert!(res.forbidden_flags_found.is_empty());
    }

    #[test]
    fn rejects_gpl_or_v3_ffmpeg_builds() {
        let gpl = check_ffmpeg_license(
            "avcodec-63.dll",
            "GPL version 2 or later",
            "--enable-shared --enable-gpl --enable-libx264",
        );
        assert!(!gpl.passed);
        assert_eq!(
            gpl.forbidden_flags_found,
            vec!["--enable-gpl", "--enable-libx264"]
        );

        let v3 = check_ffmpeg_license(
            "avcodec-63.dll",
            "LGPL version 3 or later",
            "--enable-shared --enable-version3",
        );
        assert!(!v3.passed);
        assert_eq!(v3.forbidden_flags_found, vec!["--enable-version3"]);
    }

    #[test]
    fn validates_mpv_gpl_false_flag() {
        let ok = check_mpv_config(
            "mpv v0.42.0",
            (2 << 16) | 6,
            "-Dgpl=false -Dlibmpv=true -Dd3d11=enabled",
        );
        assert!(ok.passed);

        let bad = check_mpv_config("mpv v0.42.0", (2 << 16) | 6, "-Dgpl=true -Dlibmpv=true");
        assert!(!bad.passed);
    }
}
