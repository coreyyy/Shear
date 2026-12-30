use std::ffi::OsStr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use shear_domain::{
    ExportChoices, ExportMode, FrameRateCap, QualityLevel, ResolutionCap, TranscodeAudioMode,
    VideoCodecChoice,
};

use crate::state::MAX_SIZE_LIMIT_MB;
use crate::updates::{UpdateHistory, Version};

pub const DEFAULT_VOLUME: f64 = 0.75;
pub const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;

pub const MIN_WINDOW_WIDTH: f32 = 960.0;
pub const MAX_WINDOW_WIDTH: f32 = 3840.0;
pub const MIN_WINDOW_HEIGHT: f32 = 640.0;
pub const MAX_WINDOW_HEIGHT: f32 = 2160.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// What every version without a theme setting looked like.
const THEME_BEFORE_THE_SETTING: ThemeChoice = ThemeChoice::Dark;

impl ThemeChoice {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|choice| choice.name() == name)
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JumpStep {
    One,
    #[default]
    Five,
    Ten,
    Thirty,
}

impl JumpStep {
    pub const ALL: [Self; 4] = [Self::One, Self::Five, Self::Ten, Self::Thirty];

    #[must_use]
    pub const fn seconds(self) -> f64 {
        match self {
            Self::One => 1.0,
            Self::Five => 5.0,
            Self::Ten => 10.0,
            Self::Thirty => 30.0,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::One => "1 s",
            Self::Five => "5 s",
            Self::Ten => "10 s",
            Self::Thirty => "30 s",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::One => "1",
            Self::Five => "5",
            Self::Ten => "10",
            Self::Thirty => "30",
        }
    }

    fn from_name(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|step| step.name() == name)
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExportFolder {
    #[default]
    LastUsed,
    NextToSource,
    Fixed(PathBuf),
}

impl ExportFolder {
    const fn name(&self) -> &'static str {
        match self {
            Self::LastUsed => "last_used",
            Self::NextToSource => "next_to_source",
            Self::Fixed(_) => "fixed",
        }
    }

    fn from_name(name: &str, path: String) -> Self {
        match name {
            "next_to_source" => Self::NextToSource,
            "fixed" if !path.is_empty() => Self::Fixed(path.into()),
            _ => Self::LastUsed,
        }
    }

    #[must_use]
    pub fn resolve(&self, last_used: Option<&Path>) -> Option<PathBuf> {
        match self {
            Self::LastUsed => last_used.map(Path::to_path_buf),
            Self::NextToSource => None,
            Self::Fixed(dir) => dir.is_dir().then(|| dir.clone()),
        }
    }
}

/// How a remembered export choice is written in `prefs.json`.
trait ExportToken: Copy + Default + 'static {
    const CHOICES: &'static [Self];

    fn name(self) -> &'static str;

    fn from_name(name: &str) -> Self {
        Self::CHOICES
            .iter()
            .copied()
            .find(|choice| choice.name() == name)
            .unwrap_or_default()
    }
}

impl ExportToken for ExportMode {
    const CHOICES: &'static [Self] = &Self::ALL;

    fn name(self) -> &'static str {
        match self {
            Self::Lossless => "lossless",
            Self::Transcode => "reencode",
        }
    }
}

impl ExportToken for Option<VideoCodecChoice> {
    const CHOICES: &'static [Self] = &[
        None,
        Some(VideoCodecChoice::H264),
        Some(VideoCodecChoice::Hevc),
        Some(VideoCodecChoice::Av1),
    ];

    fn name(self) -> &'static str {
        match self {
            None => "source",
            Some(VideoCodecChoice::H264) => "h264",
            Some(VideoCodecChoice::Hevc) => "hevc",
            Some(VideoCodecChoice::Av1) => "av1",
        }
    }
}

impl ExportToken for QualityLevel {
    const CHOICES: &'static [Self] = &Self::ALL;

    fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Balanced => "balanced",
            Self::High => "high",
        }
    }
}

impl ExportToken for ResolutionCap {
    const CHOICES: &'static [Self] = &Self::ALL;

    fn name(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::P1440 => "1440p",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }
}

impl ExportToken for FrameRateCap {
    const CHOICES: &'static [Self] = &Self::ALL;

    fn name(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Fps60 => "60",
            Self::Fps30 => "30",
        }
    }
}

impl ExportToken for TranscodeAudioMode {
    const CHOICES: &'static [Self] = &Self::ALL;

    fn name(self) -> &'static str {
        match self {
            Self::AutoPassthru => "auto",
            Self::Aac => "aac",
            Self::Mute => "off",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub export_folder: ExportFolder,
    pub strip_metadata: bool,
    pub jump_step: JumpStep,
    pub check_for_updates: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserPrefs {
    pub volume: f64,
    pub muted: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub inspector_open: bool,
    pub snap_to_keyframes: bool,
    pub last_export_dir: Option<PathBuf>,
    pub settings: Settings,
    pub export: ExportChoices,
    pub updates: UpdateHistory,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
            muted: false,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            inspector_open: true,
            snap_to_keyframes: false,
            last_export_dir: None,
            settings: Settings::default(),
            export: ExportChoices::default(),
            updates: UpdateHistory::default(),
        }
    }
}

impl UserPrefs {
    #[must_use]
    pub fn clamped(self) -> Self {
        let volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            DEFAULT_VOLUME
        };
        let window_width = if self.window_width.is_finite() {
            self.window_width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH)
        } else {
            DEFAULT_WINDOW_WIDTH
        };
        let window_height = if self.window_height.is_finite() {
            self.window_height
                .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT)
        } else {
            DEFAULT_WINDOW_HEIGHT
        };
        Self {
            volume,
            muted: self.muted,
            window_width,
            window_height,
            inspector_open: self.inspector_open,
            snap_to_keyframes: self.snap_to_keyframes,
            last_export_dir: self
                .last_export_dir
                .filter(|dir| !dir.as_os_str().is_empty()),
            settings: self.settings,
            export: self.export,
            updates: self.updates,
        }
    }

    #[must_use]
    pub fn summary(&self) -> String {
        let export = &self.export;
        let size_limit = export
            .size_limit_mb
            .map_or_else(|| "off".to_owned(), |mb| format!("{mb}mb"));
        format!(
            "volume={:.2} muted={} inspector_open={} window={:.0}x{:.0} theme={} \
             export_folder={} strip_metadata={} jump_step={} check_for_updates={} \
             export=mode:{},codec:{},quality:{},limit:{size_limit},res:{},fps:{},audio:{}",
            self.volume,
            self.muted,
            self.inspector_open,
            self.window_width,
            self.window_height,
            self.settings.theme.name(),
            self.settings.export_folder.name(),
            self.settings.strip_metadata,
            self.settings.jump_step.name(),
            self.settings.check_for_updates,
            export.mode.name(),
            export.codec.name(),
            export.quality.name(),
            export.max_resolution.name(),
            export.max_fps.name(),
            export.audio.name()
        )
    }

    #[must_use]
    pub fn to_json(&self) -> String {
        let p = self.clone().clamped();
        let mut out = format!(
            "{{\n  \"volume\": {},\n  \"muted\": {},\n  \"window_width\": {},\n  \"window_height\": {},\n  \"inspector_open\": {},\n  \"snap_to_keyframes\": {},\n  \"theme\": \"{}\",\n  \"strip_metadata\": {},\n  \"jump_step\": \"{}\",\n  \"check_for_updates\": {},\n  \"export_folder\": \"{}\"",
            p.volume,
            p.muted,
            p.window_width,
            p.window_height,
            p.inspector_open,
            p.snap_to_keyframes,
            p.settings.theme.name(),
            p.settings.strip_metadata,
            p.settings.jump_step.name(),
            p.settings.check_for_updates,
            p.settings.export_folder.name()
        );
        if let ExportFolder::Fixed(dir) = &p.settings.export_folder {
            out.push_str(",\n  \"export_folder_path\": ");
            push_json_escaped_string(&mut out, &dir.to_string_lossy());
        }
        for (key, name) in [
            ("export_mode", p.export.mode.name()),
            ("export_codec", p.export.codec.name()),
            ("export_quality", p.export.quality.name()),
            ("export_max_resolution", p.export.max_resolution.name()),
            ("export_max_fps", p.export.max_fps.name()),
            ("export_audio", p.export.audio.name()),
        ] {
            out.push_str(&format!(",\n  \"{key}\": \"{name}\""));
        }
        if let Some(mb) = p.export.size_limit_mb {
            out.push_str(&format!(",\n  \"export_size_limit_mb\": {mb}"));
        }
        if let Some(dir) = &p.last_export_dir {
            out.push_str(",\n  \"last_export_dir\": ");
            push_json_escaped_string(&mut out, &dir.to_string_lossy());
        }
        if let Some(at) = p.updates.last_check {
            out.push_str(&format!(",\n  \"last_update_check\": {at}"));
        }
        if let Some(version) = p.updates.dismissed {
            out.push_str(&format!(",\n  \"dismissed_update\": \"{version}\""));
        }
        out.push_str("\n}\n");
        out
    }

    pub fn from_json(raw: &str) -> Result<Self, &'static str> {
        let mut parser = JsonParser::new(raw);
        parser.skip_ws();
        parser.expect_byte(b'{')?;
        parser.skip_ws();

        let mut prefs = Self::default();
        prefs.settings.theme = THEME_BEFORE_THE_SETTING;
        if parser.peek() == Some(b'}') {
            parser.pos += 1;
            parser.skip_ws();
            if !parser.is_eof() {
                return Err("trailing characters after JSON object");
            }
            return Ok(prefs.clamped());
        }

        let mut export_folder = String::new();
        let mut export_folder_path = String::new();
        loop {
            parser.skip_ws();
            let key = parser.parse_string()?;
            parser.skip_ws();
            parser.expect_byte(b':')?;
            parser.skip_ws();

            match key.as_str() {
                "volume" => prefs.volume = parser.parse_f64()?,
                "muted" => prefs.muted = parser.parse_bool()?,
                "window_width" => prefs.window_width = parser.parse_f64()? as f32,
                "window_height" => prefs.window_height = parser.parse_f64()? as f32,
                "inspector_open" => prefs.inspector_open = parser.parse_bool()?,
                "snap_to_keyframes" => prefs.snap_to_keyframes = parser.parse_bool()?,
                "last_export_dir" => prefs.last_export_dir = Some(parser.parse_string()?.into()),
                "strip_metadata" => prefs.settings.strip_metadata = parser.parse_bool()?,
                "theme" => {
                    prefs.settings.theme = ThemeChoice::from_name(&parser.parse_name_or_skip()?);
                }
                "jump_step" => {
                    prefs.settings.jump_step = JumpStep::from_name(&parser.parse_name_or_skip()?);
                }
                "export_folder" => export_folder = parser.parse_name_or_skip()?,
                "export_folder_path" => export_folder_path = parser.parse_string()?,
                "export_mode" => prefs.export.mode = parser.parse_export_token()?,
                "export_codec" => prefs.export.codec = parser.parse_export_token()?,
                "export_quality" => prefs.export.quality = parser.parse_export_token()?,
                "export_size_limit_mb" => {
                    prefs.export.size_limit_mb = parser.parse_size_limit_or_skip()?;
                }
                "export_max_resolution" => {
                    prefs.export.max_resolution = parser.parse_export_token()?;
                }
                "export_max_fps" => prefs.export.max_fps = parser.parse_export_token()?,
                "export_audio" => prefs.export.audio = parser.parse_export_token()?,
                // Only a plain `true` may let Shear use the network by itself.
                "check_for_updates" => {
                    prefs.settings.check_for_updates = parser.parse_raw()? == "true";
                }
                "last_update_check" => {
                    prefs.updates.last_check = parser.parse_raw()?.parse().ok();
                }
                "dismissed_update" => {
                    prefs.updates.dismissed = Version::parse(&parser.parse_name_or_skip()?);
                }
                _ => parser.skip_value(0)?,
            }

            parser.skip_ws();
            match parser.peek() {
                Some(b',') => {
                    parser.pos += 1;
                }
                Some(b'}') => {
                    parser.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or '}' in JSON object"),
            }
        }

        parser.skip_ws();
        if !parser.is_eof() {
            return Err("trailing characters after JSON object");
        }
        prefs.settings.export_folder = ExportFolder::from_name(&export_folder, export_folder_path);
        Ok(prefs.clamped())
    }

    #[must_use]
    pub fn load_from_path(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| Self::from_json(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let body = self.to_json();
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &body).is_ok() {
            if std::fs::rename(&tmp, path).is_ok() {
                return Ok(());
            }
            let _ = std::fs::remove_file(&tmp);
        }
        std::fs::write(path, body)
    }
}

#[must_use]
pub fn prefs_path_from(local_appdata: Option<&OsStr>, fallback: &Path) -> PathBuf {
    local_appdata
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Shear").join("prefs.json"))
        .unwrap_or_else(|| fallback.join("shear-prefs.json"))
}

#[must_use]
pub fn default_prefs_path() -> PathBuf {
    let local_appdata = std::env::var_os("LOCALAPPDATA");
    prefs_path_from(local_appdata.as_deref(), &std::env::temp_dir())
}

pub fn push_json_escaped_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

const MAX_SKIP_DEPTH: usize = 16;

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(raw: &'a str) -> Self {
        let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        Self {
            src: stripped.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), &'static str> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err("unexpected token")
        }
    }

    fn parse_string(&mut self) -> Result<String, &'static str> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or("unterminated string escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self
                                .src
                                .get(self.pos..self.pos + 4)
                                .ok_or("truncated unicode escape")?;
                            self.pos += 4;
                            let hex_str =
                                std::str::from_utf8(hex).map_err(|_| "invalid unicode escape")?;
                            let code = u32::from_str_radix(hex_str, 16)
                                .map_err(|_| "invalid unicode hex")?;
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                        }
                        _ => return Err("invalid string escape"),
                    }
                }
                c if c < 0x20 => return Err("unescaped control character in string"),
                first => {
                    // Decode UTF-8 char from `&self.src[self.pos - 1..]`.
                    let start = self.pos - 1;
                    let len = if first < 0x80 {
                        1
                    } else if first & 0xE0 == 0xC0 {
                        2
                    } else if first & 0xF0 == 0xE0 {
                        3
                    } else if first & 0xF8 == 0xF0 {
                        4
                    } else {
                        return Err("invalid utf-8 in string");
                    };
                    let slice = self
                        .src
                        .get(start..start + len)
                        .ok_or("truncated utf-8 in string")?;
                    let s = std::str::from_utf8(slice).map_err(|_| "invalid utf-8 in string")?;
                    out.push_str(s);
                    self.pos = start + len;
                }
            }
        }
        Err("unterminated JSON string")
    }

    fn parse_name_or_skip(&mut self) -> Result<String, &'static str> {
        if self.peek() == Some(b'"') {
            return self.parse_string();
        }
        self.skip_value(0)?;
        Ok(String::new())
    }

    fn parse_export_token<T: ExportToken>(&mut self) -> Result<T, &'static str> {
        Ok(T::from_name(&self.parse_name_or_skip()?))
    }

    /// The next value as written, whatever its type.
    fn parse_raw(&mut self) -> Result<&'a str, &'static str> {
        let start = self.pos;
        self.skip_value(0)?;
        std::str::from_utf8(&self.src[start..self.pos]).map_err(|_| "invalid utf-8 in value")
    }

    fn parse_size_limit_or_skip(&mut self) -> Result<Option<NonZeroU32>, &'static str> {
        Ok(self
            .parse_raw()?
            .parse::<NonZeroU32>()
            .ok()
            .filter(|mb| mb.get() <= MAX_SIZE_LIMIT_MB))
    }

    fn parse_bool(&mut self) -> Result<bool, &'static str> {
        if self.src[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.src[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err("expected JSON boolean")
        }
    }

    fn parse_number(&mut self) -> Result<&'a str, &'static str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("expected JSON number"),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digit after decimal point");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digit in exponent");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        std::str::from_utf8(&self.src[start..self.pos]).map_err(|_| "invalid number utf-8")
    }

    fn parse_f64(&mut self) -> Result<f64, &'static str> {
        let val = self
            .parse_number()?
            .parse::<f64>()
            .map_err(|_| "invalid f64 number")?;
        if !val.is_finite() {
            return Err("non-finite JSON number");
        }
        Ok(val)
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), &'static str> {
        if depth > MAX_SKIP_DEPTH {
            return Err("JSON nesting too deep");
        }
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b't' | b'f') => {
                let _ = self.parse_bool()?;
                Ok(())
            }
            Some(b'n') => {
                if self.src[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err("invalid null token")
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let _ = self.parse_number()?;
                Ok(())
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err("expected ',' or ']' in array"),
                    }
                }
            }
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.expect_byte(b':')?;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err("expected ',' or '}' in nested object"),
                    }
                }
            }
            _ => Err("unexpected JSON value"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_prefs_round_trip_serialize_and_deserialize() {
        let custom = UserPrefs {
            volume: 0.42,
            muted: true,
            window_width: 1600.0,
            window_height: 920.0,
            inspector_open: false,
            snap_to_keyframes: true,
            last_export_dir: None,
            settings: Settings {
                theme: ThemeChoice::Light,
                export_folder: ExportFolder::NextToSource,
                strip_metadata: true,
                jump_step: JumpStep::Thirty,
                check_for_updates: true,
            },
            export: ExportChoices {
                mode: ExportMode::Transcode,
                codec: Some(VideoCodecChoice::H264),
                quality: QualityLevel::Compact,
                size_limit_mb: NonZeroU32::new(MAX_SIZE_LIMIT_MB),
                max_resolution: ResolutionCap::P1080,
                max_fps: FrameRateCap::Fps30,
                audio: TranscodeAudioMode::Mute,
            },
            updates: UpdateHistory {
                last_check: Some(1_798_668_944),
                dismissed: Version::parse("0.1.10"),
            },
        };
        let encoded = custom.to_json();
        let decoded = UserPrefs::from_json(&encoded).expect("valid prefs JSON");
        assert_eq!(decoded, custom);

        let with_dir = UserPrefs {
            last_export_dir: Some(PathBuf::from(r#"D:\Renders\"quoted"\clips"#)),
            settings: Settings {
                export_folder: ExportFolder::Fixed(r"E:\Exports\été 2026".into()),
                ..custom.settings.clone()
            },
            ..custom
        };
        assert_eq!(UserPrefs::from_json(&with_dir.to_json()).unwrap(), with_dir);

        let def = UserPrefs::default();
        assert!(!def.snap_to_keyframes);
        assert_eq!(UserPrefs::from_json(&def.to_json()).unwrap(), def);
    }

    #[test]
    fn user_prefs_clamps_out_of_range_and_non_finite_values() {
        let raw = r#"{
            "volume": 2.5,
            "muted": false,
            "window_width": 400.0,
            "window_height": 9999.0,
            "inspector_open": true
        }"#;
        let parsed = UserPrefs::from_json(raw).expect("valid out-of-range JSON");
        assert_eq!(parsed.volume, 1.0);
        assert_eq!(parsed.window_width, MIN_WINDOW_WIDTH);
        assert_eq!(parsed.window_height, MAX_WINDOW_HEIGHT);

        let neg = r#"{ "volume": -0.5, "window_width": 5000, "window_height": -100 }"#;
        let parsed_neg = UserPrefs::from_json(neg).expect("valid negative JSON");
        assert_eq!(parsed_neg.volume, 0.0);
        assert_eq!(parsed_neg.window_width, MAX_WINDOW_WIDTH);
        assert_eq!(parsed_neg.window_height, MIN_WINDOW_HEIGHT);

        let non_finite = UserPrefs {
            volume: f64::NAN,
            muted: true,
            window_width: f32::INFINITY,
            window_height: f32::NEG_INFINITY,
            inspector_open: false,
            snap_to_keyframes: true,
            last_export_dir: None,
            settings: Settings::default(),
            export: ExportChoices::default(),
            updates: UpdateHistory::default(),
        }
        .clamped();
        assert_eq!(non_finite.volume, DEFAULT_VOLUME);
        assert_eq!(non_finite.window_width, DEFAULT_WINDOW_WIDTH);
        assert_eq!(non_finite.window_height, DEFAULT_WINDOW_HEIGHT);
        assert!(non_finite.muted);
        assert!(!non_finite.inspector_open);
        assert!(non_finite.snap_to_keyframes);
    }

    #[test]
    fn user_prefs_partial_and_unknown_fields_preserve_defaults() {
        let raw = r#"{
            "unknown_nested": {"a": [1, true, null, "hi"]},
            "volume": 0.35,
            "inspector_open": false,
            "future_flag": true
        }"#;
        let parsed = UserPrefs::from_json(raw).expect("forward-compatible JSON");
        assert_eq!(
            parsed,
            UserPrefs {
                volume: 0.35,
                muted: false,
                window_width: DEFAULT_WINDOW_WIDTH,
                window_height: DEFAULT_WINDOW_HEIGHT,
                inspector_open: false,
                snap_to_keyframes: false,
                last_export_dir: None,
                settings: Settings {
                    theme: ThemeChoice::Dark,
                    ..Settings::default()
                },
                export: ExportChoices::default(),
                updates: UpdateHistory::default(),
            }
        );
    }

    #[test]
    fn a_new_install_follows_windows_and_an_older_file_stays_dark() {
        let new_install = UserPrefs::load_from_path(Path::new("no-such-prefs.json"));
        assert_eq!(new_install.settings.theme, ThemeChoice::System);
        for older in ["{}", r#"{"volume": 0.35, "muted": true}"#] {
            let prefs = UserPrefs::from_json(older).unwrap();
            assert_eq!(prefs.settings.theme, ThemeChoice::Dark, "{older}");
        }
        for (raw, theme) in [
            (r#"{"theme": "system"}"#, ThemeChoice::System),
            (r#"{"theme": "light"}"#, ThemeChoice::Light),
            (r#"{"theme": "dark"}"#, ThemeChoice::Dark),
            (r#"{"theme": "sepia"}"#, ThemeChoice::System),
        ] {
            let prefs = UserPrefs::from_json(raw).unwrap();
            assert_eq!(prefs.settings.theme, theme, "{raw}");
        }
    }

    #[test]
    fn user_prefs_corrupt_or_missing_falls_back_to_default() {
        for bad in [
            "",
            "{broken",
            "[]",
            "42",
            r#"{"volume": "loud"}"#,
            r#"{"muted": 1}"#,
            r#"{"snap_to_keyframes": 1}"#,
            r#"{"volume": 0.5} trailing"#,
            r#"{"volume": 0.5,}"#,
        ] {
            assert!(
                UserPrefs::from_json(bad).is_err(),
                "expected error for corrupt JSON: {bad:?}"
            );
        }

        let dir = std::env::temp_dir().join(format!("shear_prefs_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let missing = dir.join("missing.json");
        assert_eq!(UserPrefs::load_from_path(&missing), UserPrefs::default());

        let corrupt = dir.join("corrupt.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&corrupt, "{not valid json").unwrap();
        assert_eq!(UserPrefs::load_from_path(&corrupt), UserPrefs::default());

        // Disk save + overwrite round-trip
        let path = dir.join("prefs.json");
        let first = UserPrefs {
            volume: 0.6,
            muted: false,
            window_width: 1440.0,
            window_height: 900.0,
            inspector_open: true,
            snap_to_keyframes: true,
            last_export_dir: None,
            settings: Settings::default(),
            export: ExportChoices::default(),
            updates: UpdateHistory::default(),
        };
        first.save_to_path(&path).unwrap();
        assert_eq!(UserPrefs::load_from_path(&path), first);

        let second = UserPrefs {
            volume: 0.25,
            muted: true,
            window_width: 1120.0,
            window_height: 700.0,
            inspector_open: false,
            snap_to_keyframes: false,
            last_export_dir: None,
            settings: Settings::default(),
            export: ExportChoices::default(),
            updates: UpdateHistory::default(),
        };
        second.save_to_path(&path).unwrap();
        assert_eq!(UserPrefs::load_from_path(&path), second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_choice_costs_only_itself() {
        let raw = r#"{
            "theme": "system",
            "jump_step": "45",
            "export_folder": "somewhere",
            "strip_metadata": true,
            "volume": 0.35
        }"#;
        let parsed = UserPrefs::from_json(raw).expect("unknown choices keep the file");
        assert_eq!(parsed.volume, 0.35);
        assert_eq!(
            parsed.settings,
            Settings {
                strip_metadata: true,
                ..Settings::default()
            }
        );

        let wrong_types =
            r#"{"theme": 1, "jump_step": [10], "export_folder": null, "volume": 0.35}"#;
        let parsed = UserPrefs::from_json(wrong_types).expect("so do values of another type");
        assert_eq!(parsed.volume, 0.35);
        assert_eq!(parsed.settings, Settings::default());

        let no_path = UserPrefs::from_json(r#"{"export_folder": "fixed"}"#).unwrap();
        assert_eq!(no_path.settings.export_folder, ExportFolder::LastUsed);
        let path_first = r#"{"export_folder_path": "E:\\Exports", "export_folder": "fixed"}"#;
        assert_eq!(
            UserPrefs::from_json(path_first)
                .unwrap()
                .settings
                .export_folder,
            ExportFolder::Fixed(r"E:\Exports".into())
        );
    }

    #[test]
    fn every_export_choice_comes_back_from_the_file() {
        fn check<T: ExportToken>(set: fn(&mut ExportChoices, T)) {
            for &choice in T::CHOICES {
                let mut prefs = UserPrefs::default();
                set(&mut prefs.export, choice);
                let raw = prefs.to_json();
                assert_eq!(UserPrefs::from_json(&raw).unwrap(), prefs, "{raw}");
            }
        }
        check(|export, mode| export.mode = mode);
        check(|export, codec| export.codec = codec);
        check(|export, quality| export.quality = quality);
        check(|export, cap| export.max_resolution = cap);
        check(|export, cap| export.max_fps = cap);
        check(|export, audio| export.audio = audio);
    }

    #[test]
    fn a_bad_export_choice_costs_only_itself() {
        const PICKS: [(&str, &str); 7] = [
            ("export_mode", r#""reencode""#),
            ("export_codec", r#""h264""#),
            ("export_quality", r#""compact""#),
            ("export_size_limit_mb", "25"),
            ("export_max_resolution", r#""720p""#),
            ("export_max_fps", r#""30""#),
            ("export_audio", r#""off""#),
        ];
        let load = |bad_key: &str, bad: &str| {
            let fields: String = PICKS
                .iter()
                .map(|&(key, good)| {
                    let value = if key == bad_key { bad } else { good };
                    format!(r#""{key}": {value}, "#)
                })
                .collect();
            let raw = format!(r#"{{{fields}"volume": 0.35}}"#);
            let prefs = UserPrefs::from_json(&raw).unwrap_or_else(|e| panic!("{e}: {raw}"));
            assert_eq!(prefs.volume, 0.35, "{raw}");
            prefs.export
        };
        let picked = ExportChoices {
            mode: ExportMode::Transcode,
            codec: Some(VideoCodecChoice::H264),
            quality: QualityLevel::Compact,
            size_limit_mb: NonZeroU32::new(25),
            max_resolution: ResolutionCap::P720,
            max_fps: FrameRateCap::Fps30,
            audio: TranscodeAudioMode::Mute,
        };
        assert_eq!(load("", ""), picked);

        let without = |key: &str| {
            let mut left = picked;
            let default = ExportChoices::default();
            match key {
                "export_mode" => left.mode = default.mode,
                "export_codec" => left.codec = default.codec,
                "export_quality" => left.quality = default.quality,
                "export_size_limit_mb" => left.size_limit_mb = default.size_limit_mb,
                "export_max_resolution" => left.max_resolution = default.max_resolution,
                "export_max_fps" => left.max_fps = default.max_fps,
                "export_audio" => left.audio = default.audio,
                _ => unreachable!(),
            }
            left
        };
        for (key, _) in PICKS {
            for bad in [
                r#""vp10""#,
                "1",
                "1e999",
                "true",
                "null",
                "[25]",
                r#"{"a": 1}"#,
            ] {
                if (key, bad) != ("export_size_limit_mb", "1") {
                    assert_eq!(load(key, bad), without(key), "{key}: {bad}");
                }
            }
        }
        for bad in ["0", "-25", "25.5", "10000", "4294967321", r#""25""#] {
            let key = "export_size_limit_mb";
            assert_eq!(load(key, bad), without(key), "{bad}");
        }
    }

    #[test]
    fn update_checks_stay_off_until_someone_turns_them_on() {
        assert!(!UserPrefs::default().settings.check_for_updates);
        let saved_by_0_1_5 = r#"{
            "volume": 0.35,
            "muted": false,
            "window_width": 1280,
            "window_height": 800,
            "inspector_open": true,
            "snap_to_keyframes": false,
            "theme": "light",
            "strip_metadata": true,
            "jump_step": "10",
            "export_folder": "last_used",
            "export_mode": "reencode",
            "export_codec": "h264",
            "export_quality": "high",
            "export_max_resolution": "source",
            "export_max_fps": "source",
            "export_audio": "auto"
        }"#;
        for older in ["{}", saved_by_0_1_5] {
            let prefs = UserPrefs::from_json(older).unwrap();
            assert!(!prefs.settings.check_for_updates, "{older}");
            assert_eq!(prefs.updates, UpdateHistory::default(), "{older}");
        }
        let upgraded = UserPrefs::from_json(saved_by_0_1_5).unwrap();
        assert_eq!(upgraded.settings.theme, ThemeChoice::Light);
        assert!(upgraded.settings.strip_metadata);
        assert_eq!(upgraded.export.mode, ExportMode::Transcode);
    }

    #[test]
    fn a_bad_update_value_costs_only_itself() {
        let load = |on: &str, last_check: &str, dismissed: &str| {
            let raw = format!(
                r#"{{"check_for_updates": {on}, "last_update_check": {last_check},
                    "dismissed_update": {dismissed}, "volume": 0.35}}"#
            );
            let prefs = UserPrefs::from_json(&raw).unwrap_or_else(|e| panic!("{e}: {raw}"));
            assert_eq!(prefs.volume, 0.35, "{raw}");
            let UpdateHistory {
                last_check,
                dismissed,
            } = prefs.updates;
            (prefs.settings.check_for_updates, last_check, dismissed)
        };
        let version = Version::parse("0.1.6");
        assert!(version.is_some());
        let good = ("true", "1798668944", r#""0.1.6""#);
        let read = (true, Some(1_798_668_944), version);
        assert_eq!(load(good.0, good.1, good.2), read);

        for bad in [r#""true""#, "1", "null", "[true]", r#"{"on": true}"#] {
            assert_eq!(load(bad, good.1, good.2), (false, read.1, read.2), "{bad}");
        }
        for bad in [
            r#""1798668944""#,
            "-1",
            "1.5",
            "1e9",
            "99999999999999999999",
            "null",
            "[1]",
        ] {
            assert_eq!(load(good.0, bad, good.2), (true, None, read.2), "{bad}");
        }
        for bad in [
            r#""0.1""#,
            r#""v0.1.6""#,
            r#""0.1.6 ""#,
            "0.1",
            "null",
            "[]",
        ] {
            assert_eq!(load(good.0, good.1, bad), (true, read.1, None), "{bad}");
        }
    }

    #[test]
    fn export_folder_resolves_to_a_folder_or_beside_the_source() {
        let here = std::env::temp_dir();
        let last = Path::new(r"D:\Renders");
        assert_eq!(ExportFolder::LastUsed.resolve(None), None);
        assert_eq!(
            ExportFolder::LastUsed.resolve(Some(last)),
            Some(last.to_path_buf())
        );
        assert_eq!(ExportFolder::NextToSource.resolve(Some(last)), None);
        assert_eq!(
            ExportFolder::Fixed(here.clone()).resolve(Some(last)),
            Some(here.clone())
        );
        let gone = here.join(format!("shear_no_such_folder_{}", std::process::id()));
        assert_eq!(ExportFolder::Fixed(gone).resolve(Some(last)), None);
    }

    #[test]
    fn the_diagnostics_summary_names_settings_without_any_path() {
        let prefs = UserPrefs {
            last_export_dir: Some(r"C:\Users\alice\Renders".into()),
            settings: Settings {
                theme: ThemeChoice::System,
                export_folder: ExportFolder::Fixed(r"C:\Users\alice\Exports".into()),
                strip_metadata: true,
                jump_step: JumpStep::One,
                check_for_updates: false,
            },
            export: ExportChoices {
                mode: ExportMode::Transcode,
                size_limit_mb: NonZeroU32::new(25),
                ..ExportChoices::default()
            },
            ..UserPrefs::default()
        };
        assert_eq!(
            prefs.summary(),
            "volume=0.75 muted=false inspector_open=true window=1280x800 theme=system \
             export_folder=fixed strip_metadata=true jump_step=1 check_for_updates=false \
             export=mode:reencode,codec:source,quality:high,limit:25mb,res:source,fps:source,audio:auto"
        );
    }

    #[test]
    fn prefs_path_uses_local_appdata_and_falls_back_to_temp() {
        let fallback = Path::new(r"C:\Temp");
        assert_eq!(
            prefs_path_from(Some(OsStr::new(r"C:\Users\alice\AppData\Local")), fallback),
            PathBuf::from(r"C:\Users\alice\AppData\Local\Shear\prefs.json")
        );
        assert_eq!(
            prefs_path_from(Some(OsStr::new("")), fallback),
            PathBuf::from(r"C:\Temp\shear-prefs.json")
        );
        assert_eq!(
            prefs_path_from(None, fallback),
            PathBuf::from(r"C:\Temp\shear-prefs.json")
        );
    }
}
