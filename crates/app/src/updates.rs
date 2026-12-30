//! Tells the user when GitHub has a newer Shear. It never downloads or installs one.
//!
//! Every network request Shear makes starts in [`ShearApp::ask_for_latest_release`].

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{Context, FontWeight, Pixels, Task, Window, div, prelude::*, px};
use shear_win_platform::https::{HttpsError, HttpsGet, https_get};

use crate::icons::{Glyph, icon_tinted};
use crate::theme::Theme;
use crate::{ShearApp, diagnostics, run_on_sta_thread, shape_line_width};

const API_HOST: &str = "api.github.com";
/// GitHub leaves drafts and prereleases out of this one.
const LATEST_RELEASE_PATH: &str = "/repos/coreyyy/Shear/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/coreyyy/Shear/releases/tag/v";
/// The answer is about 11 KB. GitHub's longest release notes still fit.
const MAX_ANSWER_BYTES: usize = 1024 * 1024;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

const DAY_SECS: u64 = 24 * 60 * 60;
/// Keeps the check out of the way of starting up and opening the first file.
const DELAY_AFTER_LAUNCH: Duration = Duration::from_secs(5);

/// Fields are in the order they compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

const fn cargo_number(digits: &str) -> u32 {
    match u32::from_str_radix(digits, 10) {
        Ok(number) => number,
        Err(_) => panic!("Cargo version numbers fit in 32 bits"),
    }
}

impl Version {
    pub const CURRENT: Self = Self {
        major: cargo_number(env!("CARGO_PKG_VERSION_MAJOR")),
        minor: cargo_number(env!("CARGO_PKG_VERSION_MINOR")),
        patch: cargo_number(env!("CARGO_PKG_VERSION_PATCH")),
    };

    /// Accepts only what [`fmt::Display`] writes, so nothing else can reach a URL.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        (version.to_string() == text).then_some(version)
    }

    /// Built from the numbers alone, never from a URL in GitHub's answer.
    #[must_use]
    pub fn release_url(self) -> String {
        format!("{RELEASE_PAGE}{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckError {
    Unreachable,
    Status(u32),
    UnexpectedAnswer,
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => write!(f, "Couldn't check: GitHub can't be reached"),
            Self::Status(status) => write!(f, "Couldn't check: GitHub returned error {status}"),
            Self::UnexpectedAnswer => write!(f, "Couldn't check: unexpected answer from GitHub"),
        }
    }
}

impl From<HttpsError> for CheckError {
    fn from(err: HttpsError) -> Self {
        match err {
            HttpsError::NoAnswer(_) => Self::Unreachable,
            HttpsError::Status(status) => Self::Status(status),
            HttpsError::TooLarge => Self::UnexpectedAnswer,
        }
    }
}

pub type CheckResult = Result<Version, CheckError>;
/// Blocks, so it runs on its own thread.
pub type ReleaseSource = Arc<dyn Fn() -> CheckResult + Send + Sync>;

/// Tests get a source that never answers, so none of them can reach the network.
#[must_use]
pub fn release_source() -> ReleaseSource {
    if cfg!(test) {
        Arc::new(|| Err(CheckError::Unreachable))
    } else {
        Arc::new(ask_github)
    }
}

fn ask_github() -> CheckResult {
    let answer = https_get(&HttpsGet {
        host: API_HOST,
        path: LATEST_RELEASE_PATH,
        user_agent: "Shear",
        accept: "application/vnd.github+json",
        max_bytes: MAX_ANSWER_BYTES,
        timeout: ANSWER_TIMEOUT,
    });
    let latest = match answer {
        Ok(body) => parse_release(&body),
        Err(err) => {
            diagnostics::record_session_event("update_check", &err.to_string());
            return Err(err.into());
        }
    };
    if latest.is_err() {
        diagnostics::record_session_event("update_check", "unexpected answer");
    }
    latest
}

fn parse_release(body: &[u8]) -> CheckResult {
    let release: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| CheckError::UnexpectedAnswer)?;
    let is_public = release["draft"] == false && release["prerelease"] == false;
    release["tag_name"]
        .as_str()
        .filter(|_| is_public)
        .and_then(|tag| tag.strip_prefix('v'))
        .and_then(Version::parse)
        .ok_or(CheckError::UnexpectedAnswer)
}

/// What Shear remembers about update checks between launches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpdateHistory {
    /// Seconds since 1970 when GitHub was last asked, whatever came of it.
    pub last_check: Option<u64>,
    pub dismissed: Option<Version>,
}

impl UpdateHistory {
    /// A time in the future comes from a clock that was wrong, so it does not count.
    fn check_is_due(self, now: u64) -> bool {
        self.last_check
            .and_then(|last| now.checked_sub(last))
            .is_none_or(|age| age >= DAY_SECS)
    }

    fn announces(self, latest: Version) -> bool {
        latest > Version::CURRENT && self.dismissed.is_none_or(|dismissed| latest > dismissed)
    }

    /// Two Shear windows share one file, and neither may undo the other's check or dismissal.
    #[must_use]
    pub fn merged_with_saved(self, saved: Self) -> Self {
        let now = unix_now();
        Self {
            last_check: self
                .last_check
                .max(saved.last_check.filter(|&last| last <= now)),
            dismissed: self.dismissed.max(saved.dismissed),
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl ShearApp {
    /// Counts as today's check from the start, so a check that fails is not tried again.
    pub(crate) fn ask_for_latest_release(&mut self, cx: &mut Context<Self>) -> Task<CheckResult> {
        self.update_history.last_check = Some(unix_now());
        self.persist_prefs();
        let source = self.release_source.clone();
        let bg = cx.background_executor().clone();
        cx.background_spawn(async move {
            run_on_sta_thread(&bg, "shear-update-check", move || source())
                .await
                .unwrap_or(Err(CheckError::Unreachable))
        })
    }

    pub(crate) fn check_for_updates_after_launch(&self, cx: &mut Context<Self>) {
        if !self.settings.check_for_updates {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DELAY_AFTER_LAUNCH).await;
            let Ok(Some(check)) = this.update(cx, |app, cx| {
                let due =
                    app.settings.check_for_updates && app.update_history.check_is_due(unix_now());
                due.then(|| app.ask_for_latest_release(cx))
            }) else {
                return;
            };
            let Ok(latest) = check.await else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.settings.check_for_updates && app.update_history.announces(latest) {
                    app.update_notice = Some(latest);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss_update_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dismissed) = self.update_notice.take() else {
            return;
        };
        self.update_history.dismissed = Some(dismissed);
        self.persist_prefs();
        // The button that had the focus is gone.
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Sits in the title bar, where the video cannot cover it and nothing in the editor moves.
    pub(crate) fn render_update_notice(
        &self,
        theme: &Theme,
        notice: &UpdateNotice,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let UpdateNotice { version, label, .. } = notice;
        let version = *version;
        let selector = format!("update-notice:{label}");
        let (hover_bg, press_bg, hover_fg) =
            (theme.element_hover, theme.element_active, theme.text);
        let [open_ring, dismiss_ring] = [theme.focus_ring_shadows(), theme.focus_ring_shadows()];
        div()
            .debug_selector(|| "update-notice".into())
            .flex_none()
            .w(notice.width)
            .h(px(24.0))
            .rounded(px(Theme::button_radius()))
            .bg(theme.surface_card)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .child(
                div()
                    .id("update-notice-open")
                    .debug_selector(move || selector.clone())
                    .flex_1()
                    .h_full()
                    .pl(px(NOTICE_PAD))
                    .rounded_l(px(Theme::button_radius()))
                    .flex()
                    .items_center()
                    .gap(px(NOTICE_GAP))
                    .whitespace_nowrap()
                    .text_size(px(Theme::TEXT_SM))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_muted)
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    .active(move |s| s.bg(press_bg).text_color(hover_fg))
                    .focus_visible(move |s| s.shadow(open_ring.clone()))
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&version.release_url())))
                    .child(
                        div()
                            .flex_none()
                            .size(px(NOTICE_DOT))
                            .rounded_full()
                            .bg(theme.accent_strong),
                    )
                    .child(label.clone()),
            )
            .child(
                div()
                    .id("update-notice-dismiss")
                    .group("update-notice-dismiss")
                    .debug_selector(|| "update-notice-dismiss".into())
                    .flex_none()
                    .w(px(NOTICE_DISMISS_WIDTH))
                    .h_full()
                    .rounded_r(px(Theme::button_radius()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(press_bg))
                    .focus_visible(move |s| s.shadow(dismiss_ring.clone()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss_update_notice(window, cx);
                    }))
                    .child(icon_tinted(
                        Glyph::Close,
                        12.0,
                        theme.text_muted,
                        "update-notice-dismiss",
                        theme.text,
                    )),
            )
    }
}

const NOTICE_PAD: f32 = 8.0;
const NOTICE_DOT: f32 = 6.0;
const NOTICE_GAP: f32 = 6.0;
const NOTICE_DISMISS_WIDTH: f32 = 24.0;
/// Below this much room for the file's name and details, the notice says less.
const TITLE_ROOM: f32 = 320.0;

pub struct UpdateNotice {
    version: Version,
    label: String,
    pub width: Pixels,
}

impl UpdateNotice {
    /// `room` is what the title bar has for this notice and the file's name together.
    pub fn fitted(version: Version, room: Pixels, theme: &Theme, window: &Window) -> Self {
        let sized = |label: String| {
            let text = shape_line_width(
                window,
                &theme.font_sans,
                px(Theme::TEXT_SM),
                FontWeight::MEDIUM,
                &label,
            );
            let chrome = 2.0 + 2.0 * NOTICE_PAD + NOTICE_DOT + NOTICE_GAP + NOTICE_DISMISS_WIDTH;
            Self {
                version,
                label,
                width: px(chrome + f32::from(text).ceil()),
            }
        };
        let full = sized(format!("Version {version} is available"));
        if room - full.width >= px(TITLE_ROOM) {
            full
        } else {
            sized(format!("{version} available"))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::prefs::UserPrefs;
    use crate::tests::{simulate_export, test_editor};

    pub(crate) struct Requests(Arc<AtomicUsize>);

    impl Requests {
        pub(crate) fn count(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Answers every check with `result` and counts how often Shear asks.
    pub(crate) fn answer_with(
        app: &Entity<ShearApp>,
        cx: &mut VisualTestContext,
        result: CheckResult,
    ) -> Requests {
        let count = Arc::new(AtomicUsize::new(0));
        let asked = count.clone();
        app.update(cx, |app, _| {
            app.release_source = Arc::new(move || {
                asked.fetch_add(1, Ordering::SeqCst);
                result
            });
        });
        Requests(count)
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text} is a version"))
    }

    fn launch(app: &Entity<ShearApp>, cx: &mut VisualTestContext) {
        app.update(cx, |app, cx| app.check_for_updates_after_launch(cx));
        cx.executor().advance_clock(DELAY_AFTER_LAUNCH);
        cx.run_until_parked();
    }

    fn turn_on(app: &Entity<ShearApp>, cx: &mut VisualTestContext) {
        app.update(cx, |app, _| app.settings.check_for_updates = true);
    }

    fn a_day_passes(app: &Entity<ShearApp>, cx: &mut VisualTestContext) {
        app.update(cx, |app, _| {
            let last = app.update_history.last_check.as_mut().unwrap();
            *last -= DAY_SECS;
        });
    }

    fn notice(app: &Entity<ShearApp>, cx: &VisualTestContext) -> Option<String> {
        app.read_with(cx, |app, _| app.update_notice.map(|v| v.to_string()))
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// The fields around the ones Shear reads are as GitHub sends them.
    fn github_answer(tag: &str, draft: &str, prerelease: &str) -> String {
        format!(
            r#"{{
                "url": "https://api.github.com/repos/coreyyy/Shear/releases/497022830",
                "html_url": "https://github.com/coreyyy/Shear/releases/tag/v0.1.5",
                "author": {{"login": "someone", "tag_name": "v9.9.9", "site_admin": false}},
                "tag_name": {tag},
                "name": "Any title \ud83c\udf89",
                "draft": {draft},
                "prerelease": {prerelease},
                "assets": [{{"name": "Shear-Setup-x64.exe", "size": 1, "tag_name": "v9.9.9"}}],
                "body": "Notes\r\n\r\n## New\r\n\r\n- **Quoted** \"text\""
            }}"#
        )
    }

    #[test]
    fn versions_compare_as_numbers() {
        let ordered = ["0.1.9", "0.1.10", "0.2.0", "0.10.0", "1.0.0", "1.0.10"].map(version);
        assert!(ordered.is_sorted_by(|a, b| a < b), "{ordered:?}");
        assert_eq!(version("0.1.10").to_string(), "0.1.10");
        assert!(env!("CARGO_PKG_VERSION").starts_with(&Version::CURRENT.to_string()));
    }

    #[test]
    fn only_three_plain_numbers_make_a_version() {
        for bad in [
            "",
            "1",
            "0.1",
            "0.1.6.0",
            "0..6",
            "v0.1.6",
            "01.0.0",
            "+0.1.6",
            "0.1.-6",
            " 0.1.6",
            "0.1.6\n",
            "0.1.6-beta",
            "0.1.6/../..",
            "0.1.4294967296",
            "٠.١.٦",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_answer_gives_the_version_of_its_own_tag() {
        let answer = github_answer(r#""v0.1.10""#, "false", "false");
        assert_eq!(parse_release(answer.as_bytes()), Ok(version("0.1.10")));
    }

    #[test]
    fn a_draft_a_prerelease_or_an_odd_answer_is_not_a_release() {
        let good = github_answer(r#""v0.1.6""#, "false", "false");
        let mut odd: Vec<Vec<u8>> = [
            github_answer(r#""v0.1.6""#, "true", "false"),
            github_answer(r#""v0.1.6""#, "false", "true"),
            github_answer(r#""v0.1.6""#, r#""false""#, "false"),
            github_answer(r#""v0.1.6""#, "false", "null"),
            github_answer(r#""0.1.6""#, "false", "false"),
            github_answer(r#""v0.1.6-beta""#, "false", "false"),
            github_answer(r#""v0.1.6/../../../../evil/app""#, "false", "false"),
            github_answer(r#""v0.1.6?x=&calc""#, "false", "false"),
            github_answer("16", "false", "false"),
            github_answer("null", "false", "false"),
            r#"{"tag_name": "v0.1.6"}"#.to_owned(),
            r#"{"message": "Not Found", "status": "404"}"#.to_owned(),
            "<html>Sign in to this Wi-Fi</html>".to_owned(),
            "[]".to_owned(),
            "null".to_owned(),
            String::new(),
            format!("{good} trailing"),
            "[".repeat(100_000),
        ]
        .map(String::into_bytes)
        .into();
        odd.push(vec![0xFF, 0xFE, b'{', b'}']);
        for end in [1, good.len() / 2, good.len() - 1] {
            odd.push(good.as_bytes()[..end].to_vec());
        }
        for answer in odd {
            let shown = String::from_utf8_lossy(&answer[..answer.len().min(80)]).into_owned();
            assert_eq!(
                parse_release(&answer),
                Err(CheckError::UnexpectedAnswer),
                "{shown}"
            );
        }
    }

    #[test]
    fn the_page_never_comes_from_the_answer() {
        for hostile in [
            "https://evil.example/Shear",
            "http://github.com/coreyyy/Shear/releases/tag/v0.1.5",
            "file:///C:/Windows/System32/calc.exe",
        ] {
            let answer = github_answer(r#""v0.1.6""#, "false", "false").replace(
                "https://github.com/coreyyy/Shear/releases/tag/v0.1.5",
                hostile,
            );
            assert!(answer.contains(hostile));
            assert_eq!(
                parse_release(answer.as_bytes()).unwrap().release_url(),
                "https://github.com/coreyyy/Shear/releases/tag/v0.1.6"
            );
        }
    }

    #[test]
    fn a_failure_never_reads_as_up_to_date() {
        for (https, shown) in [
            (HttpsError::NoAnswer("offline".into()), "can't be reached"),
            (HttpsError::Status(403), "returned error 403"),
            (HttpsError::TooLarge, "unexpected answer"),
        ] {
            let line = CheckError::from(https).to_string();
            assert!(line.starts_with("Couldn't check: "), "{line}");
            assert!(line.contains(shown), "{line}");
        }
    }

    #[test]
    fn a_check_is_due_once_a_day() {
        let now = 1_798_668_944;
        let due = |last_check| {
            let history = UpdateHistory {
                last_check,
                dismissed: None,
            };
            history.check_is_due(now)
        };
        assert!(due(None));
        assert!(!due(Some(now)));
        assert!(!due(Some(now - DAY_SECS + 1)));
        assert!(due(Some(now - DAY_SECS)));
        assert!(due(Some(now + 60)), "the clock was wrong back then");
        assert!(due(Some(u64::MAX)));
    }

    #[test]
    fn another_windows_check_and_dismissal_survive_a_save() {
        let now = unix_now();
        let history = |last_check, dismissed: Option<&str>| UpdateHistory {
            last_check,
            dismissed: dismissed.map(version),
        };
        let stale = history(Some(now - 500), None);
        let saved = history(Some(now - 5), Some("0.1.6"));
        assert_eq!(stale.merged_with_saved(saved), saved);
        assert_eq!(saved.merged_with_saved(stale), saved);
        assert_eq!(saved.merged_with_saved(UpdateHistory::default()), saved);
        let from_a_wrong_clock = history(Some(now + 9_999), None);
        assert_eq!(saved.merged_with_saved(from_a_wrong_clock), saved);
    }

    #[gpui::test]
    fn with_the_switch_off_shear_never_asks(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let requests = answer_with(&app, cx, Ok(version("999.0.0")));
        launch(&app, cx);
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(requests.count(), 0);

        turn_on(&app, cx);
        app.update(cx, |app, cx| {
            app.check_for_updates_after_launch(cx);
            app.settings.check_for_updates = false;
        });
        cx.executor().advance_clock(DELAY_AFTER_LAUNCH);
        cx.run_until_parked();
        assert_eq!(requests.count(), 0, "turned off before the check began");
        assert_eq!(
            app.read_with(cx, |app, _| app.update_history.last_check),
            None
        );
    }

    #[gpui::test]
    fn a_launch_asks_at_most_once_a_day(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let status = |cx: &VisualTestContext| {
            app.read_with(cx, |app, _| {
                (app.status.line.clone(), app.status.generation)
            })
        };
        let before = status(cx);
        for result in [Ok(Version::CURRENT), Err(CheckError::Unreachable)] {
            let requests = answer_with(&app, cx, result);
            turn_on(&app, cx);
            app.update(cx, |app, cx| {
                app.update_history = UpdateHistory::default();
                app.check_for_updates_after_launch(cx);
            });
            cx.run_until_parked();
            assert_eq!(requests.count(), 0, "not while Shear starts");
            cx.executor().advance_clock(DELAY_AFTER_LAUNCH);
            cx.run_until_parked();
            assert_eq!(requests.count(), 1);
            launch(&app, cx);
            assert_eq!(requests.count(), 1, "the same day");
            a_day_passes(&app, cx);
            launch(&app, cx);
            assert_eq!(requests.count(), 2);

            assert_eq!(notice(&app, cx), None, "{result:?} has nothing to announce");
            assert_eq!(status(cx), before, "{result:?} stays silent");
        }
    }

    #[gpui::test]
    fn a_dismissed_version_stays_away_until_a_newer_one(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        app.update(cx, |app, _| {
            app.is_automated_run = false;
            app.prefs_path.clone_from(&file);
        });
        turn_on(&app, cx);
        answer_with(&app, cx, Ok(version("999.0.9")));
        launch(&app, cx);
        assert_eq!(notice(&app, cx).as_deref(), Some("999.0.9"));
        click(cx, "update-notice-dismiss");
        assert_eq!(notice(&app, cx), None);
        assert!(cx.debug_bounds("update-notice").is_none());
        assert_eq!(cx.opened_url(), None);

        let saved = UserPrefs::load_from_path(&file);
        assert!(saved.settings.check_for_updates);
        assert_eq!(saved.updates.dismissed, Some(version("999.0.9")));
        assert!(saved.updates.last_check.is_some());

        app.update(cx, |app, _| {
            app.update_history = UpdateHistory::default();
            app.persist_prefs();
        });
        let resaved = UserPrefs::load_from_path(&file);
        assert_eq!(resaved.updates, saved.updates, "a window opened earlier");

        let (next, cx) = cx.add_window_view(|window, cx| {
            ShearApp::new(window, cx, Path::new(""), None, vec![], saved.clone())
        });
        for (latest, shown) in [
            ("999.0.9", None),
            ("999.0.8", None),
            ("999.0.10", Some("999.0.10")),
        ] {
            let requests = answer_with(&next, cx, Ok(version(latest)));
            a_day_passes(&next, cx);
            launch(&next, cx);
            assert_eq!(requests.count(), 1);
            assert_eq!(notice(&next, cx).as_deref(), shown, "{latest}");
        }
    }

    #[gpui::test]
    fn the_notice_stays_out_of_the_way(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        turn_on(&app, cx);
        answer_with(&app, cx, Ok(version("999.0.0")));
        let _job = app.update(cx, |app, _| {
            app.is_paused = false;
            simulate_export(app, false)
        });
        cx.run_until_parked();
        let stage = cx.debug_bounds("video-stage").unwrap();
        let focused = cx.update(|window, cx| window.focused(cx));
        launch(&app, cx);
        assert!(cx.debug_bounds("update-notice").is_some());
        assert_eq!(cx.debug_bounds("video-stage"), Some(stage), "nothing moves");
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
        assert_eq!(cx.windows().len(), 1);
        app.read_with(cx, |app, _| {
            assert!(!app.is_paused, "playback goes on");
            assert!(app.active_export.is_some(), "so does the export");
        });

        click(cx, "update-notice:Version 999.0.0 is available");
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/coreyyy/Shear/releases/tag/v999.0.0")
        );
        app.read_with(cx, |app, _| {
            assert_eq!(
                app.update_history.dismissed, None,
                "reading is not dismissing"
            );
        });

        cx.update(|window, cx| window.blur(cx));
        app.update_in(cx, |app, window, cx| app.dismiss_update_notice(window, cx));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
    }

    #[gpui::test]
    fn the_notice_fits_the_title_bar_at_every_size(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        app.update(cx, |app, cx| {
            app.update_notice = Some(version("999.10.10"));
            app.set_inspector_open(false);
            cx.notify();
        });
        for (width, label) in [
            (960.0, "update-notice:999.10.10 available"),
            (1280.0, "update-notice:Version 999.10.10 is available"),
            (1920.0, "update-notice:Version 999.10.10 is available"),
        ] {
            cx.simulate_resize(size(px(width), px(640.0)));
            cx.run_until_parked();
            assert!(cx.debug_bounds(label).is_some(), "{label} at {width}");
            let notice = cx.debug_bounds("update-notice").unwrap();
            let dismiss = cx.debug_bounds("update-notice-dismiss").unwrap();
            let center = cx.debug_bounds("title-center-span").unwrap();
            let name = cx.debug_bounds("title-filename").unwrap();
            let undo = cx.debug_bounds("btn-undo").unwrap();
            assert!(center.right() <= notice.left(), "{width}");
            assert!(notice.right() <= undo.left(), "{width}");
            assert!(dismiss.right() <= notice.right(), "{width}");
            assert!(name.right() <= center.right(), "{width}");
            assert!(cx.debug_bounds("title-filename:clip.mp4").is_some());
            let gear = cx.debug_bounds("btn-settings").unwrap();
            assert!(gear.right() <= px(width - 3.0 * Theme::CAPTION_BUTTON_WIDTH));
        }
    }
}
