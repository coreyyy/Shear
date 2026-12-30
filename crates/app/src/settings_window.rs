//! It is a window of its own because the native video covers anything GPUI draws over it.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, AnyWindowHandle, Bounds, Context, Div, ElementId, FocusHandle, FontWeight,
    KeyDownEvent, Pixels, Render, ScrollHandle, Stateful, Subscription, TitlebarOptions,
    WeakEntity, Window, WindowBounds, WindowControlArea, WindowOptions, div, point, prelude::*, px,
    size, transparent_black,
};
use shear_win_platform::PlatformError;
use shear_win_platform::dialogs::{choose_folder_dialog, reveal_in_explorer};
use shear_win_platform::window::set_window_owner;

use crate::icons::{Glyph, icon};
use crate::prefs::{ExportFolder, JumpStep, Settings, ThemeChoice};
use crate::theme::Theme;
use crate::ui_kit::{
    ButtonStyle, SHEET_COL_GAP, SegChoice, button, inspector_scroll_chrome, kbd, labeled_row,
    nav_tab, section_label, segmented_choice, toggle, tooltip, window_close_button,
};
use crate::updates::{CheckError, CheckResult, Version};
use crate::{
    ShearApp, TextSpec, apply_window_icon, diagnostics, extract_win32_hwnd, file_display_name,
    fit_tail_path_to_width, keep_frame_in_theme, run_on_sta_thread,
};

const WINDOW_WIDTH: f32 = 460.0;
const WINDOW_HEIGHT: f32 =
    Theme::TITLEBAR_HEIGHT + Theme::INSPECTOR_NAV_HEIGHT + shortcuts_height() + FOOTER_HEIGHT;
const FOOTER_HEIGHT: f32 = 44.0;
const PAD_X: f32 = 16.0;
const LABEL_WIDTH: f32 = 104.0;
const ROW_HEIGHT: f32 = 32.0;
const CONTROL_WIDTH: f32 = WINDOW_WIDTH - 2.0 * PAD_X - LABEL_WIDTH - SHEET_COL_GAP;
/// Border, padding, icon, "Change" and the gaps between them.
const FOLDER_ROW_CHROME: f32 = 100.0;

const LIST_PADDING: f32 = 8.0;
const LIST_ROW_HEIGHT: f32 = 20.0;
const LIST_DIVIDER_GAP: f32 = 5.0;

const fn shortcuts_height() -> f32 {
    let mut rows = 0;
    let mut group = 0;
    while group < SHORTCUT_GROUPS.len() {
        rows += SHORTCUT_GROUPS[group].len();
        group += 1;
    }
    let dividers = (SHORTCUT_GROUPS.len() - 1) as f32 * (2.0 * LIST_DIVIDER_GAP + 1.0);
    2.0 * LIST_PADDING + rows as f32 * LIST_ROW_HEIGHT + dividers
}

#[derive(Clone, Copy)]
enum ShortcutToken {
    Key(&'static str),
    Gesture(&'static str),
    Sep(&'static str),
}

type ShortcutRow = (&'static str, bool, &'static [ShortcutToken]);

const SHORTCUT_GROUPS: [&[ShortcutRow]; 3] = {
    use ShortcutToken::{Gesture, Key, Sep};
    [
        &[
            (
                "Play / preview export",
                false,
                &[Key("Space"), Sep("/"), Key("P")],
            ),
            ("Jump back / forward", false, &[Key("←/→")]),
            ("Jump 10% of the timeline", false, &[Key("Alt"), Key("←/→")]),
            (
                "Previous / next pin or cut",
                false,
                &[Key("Shift"), Key("←/→")],
            ),
            ("Step frame", false, &[Key(","), Key(".")]),
            (
                "Shuttle / loop",
                false,
                &[Key("J"), Key("K"), Key("L"), Sep("/"), Key("\\")],
            ),
            (
                "Playback speed",
                false,
                &[Key("Shift"), Key("<"), Sep("/"), Key(">")],
            ),
            ("Go to time", false, &[Key("G"), Sep("/"), Gesture("Click")]),
        ],
        &[
            (
                "Trim in / out",
                false,
                &[Key("I"), Sep("/"), Key("O"), Sep("/"), Gesture("Drag")],
            ),
            (
                "Crop / swap sides / draw",
                false,
                &[Key("C"), Sep("/"), Key("X"), Sep("/"), Gesture("Drag")],
            ),
            (
                "Move crop (Shift for 10 px)",
                false,
                &[Key("Ctrl"), Key("Arrows")],
            ),
            (
                "Hide outside crop / guide",
                false,
                &[Key("H"), Sep("/"), Key("Shift"), Key("O")],
            ),
            ("Toggle pin", true, &[Key("M")]),
            ("Split / add clip", false, &[Key("S"), Sep("/"), Key("A")]),
            ("Context menu", false, &[Gesture("Right-click")]),
            (
                "Snapping off / crop from middle",
                false,
                &[Gesture("Hold"), Key("Alt")],
            ),
            (
                "Reorder / remove clip",
                false,
                &[Key("Alt"), Key("↑/↓"), Sep("/"), Key("Del")],
            ),
        ],
        &[
            (
                "Scrub / pan",
                false,
                &[Gesture("Drag"), Sep("/"), Key("Shift"), Gesture("Scroll")],
            ),
            (
                "Fine scrub / keep crop shape",
                false,
                &[Key("Shift"), Gesture("Drag")],
            ),
            (
                "Zoom / fit",
                false,
                &[
                    Gesture("Scroll"),
                    Sep("/"),
                    Gesture("Dbl-click"),
                    Sep("/"),
                    Key("0"),
                ],
            ),
            ("Volume +5% / −5%", false, &[Key("Shift"), Key("↑/↓")]),
            (
                "Undo / redo",
                false,
                &[Key("Ctrl"), Key("Z"), Sep("/"), Key("Y")],
            ),
            (
                "Save PNG frame",
                false,
                &[Key("Ctrl"), Key("Shift"), Key("S")],
            ),
            ("Copy export", false, &[Key("Ctrl"), Key("Shift"), Key("C")]),
            (
                "Previous / next file",
                false,
                &[Key("PgUp"), Sep("/"), Key("PgDn")],
            ),
            ("Switch tabs", false, &[Key("1"), Key("2"), Key("3")]),
            ("Open media", false, &[Key("Ctrl"), Key("O")]),
            ("Settings", false, &[Key("Ctrl"), Key(",")]),
        ],
    ]
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderChoice {
    LastUsed,
    NextToSource,
    Choose,
}

impl From<&ExportFolder> for FolderChoice {
    fn from(folder: &ExportFolder) -> Self {
        match folder {
            ExportFolder::LastUsed => Self::LastUsed,
            ExportFolder::NextToSource => Self::NextToSource,
            ExportFolder::Fixed(_) => Self::Choose,
        }
    }
}

struct FooterStatus {
    line: String,
    is_error: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateStatus {
    NotAsked,
    Checking,
    UpToDate,
    Available(Version),
    Failed(CheckError),
}

impl From<CheckResult> for UpdateStatus {
    fn from(result: CheckResult) -> Self {
        match result {
            Ok(latest) if latest > Version::CURRENT => Self::Available(latest),
            Ok(_) => Self::UpToDate,
            Err(err) => Self::Failed(err),
        }
    }
}

impl UpdateStatus {
    fn line(self) -> String {
        match self {
            Self::NotAsked => "Asks GitHub for the latest version".to_owned(),
            Self::Checking => "Checking…".to_owned(),
            Self::UpToDate => "Shear is up to date".to_owned(),
            Self::Available(latest) => format!("Version {latest} is available"),
            Self::Failed(err) => err.to_string(),
        }
    }
}

pub struct SettingsWindow {
    app: WeakEntity<ShearApp>,
    app_window: AnyWindowHandle,
    window: Option<AnyWindowHandle>,
    app_window_closed: Option<Subscription>,
    focus: FocusHandle,
    tab: SettingsTab,
    shortcuts_scroll: ScrollHandle,
    choosing_folder: bool,
    update_status: UpdateStatus,
    status: Option<FooterStatus>,
}

fn settings_bounds(app: Bounds<Pixels>, screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = size(
        px(WINDOW_WIDTH).min(screen.size.width),
        px(WINDOW_HEIGHT).min(screen.size.height),
    );
    let centered = Bounds::centered_at(app.center(), size).origin;
    let origin = point(
        centered.x.clamp(screen.left(), screen.right() - size.width),
        centered
            .y
            .clamp(screen.top(), screen.bottom() - size.height),
    );
    Bounds::new(origin, size)
}

impl ShearApp {
    pub(crate) fn open_settings(
        &mut self,
        tab: SettingsTab,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = self.settings_window.upgrade() {
            let open = settings.update(cx, |view, cx| {
                view.tab = tab;
                cx.notify();
                view.window
            });
            if let Some(open) = open {
                let _ = open.update(cx, |_, window, _| window.activate_window());
            }
            return;
        }

        let app = cx.weak_entity();
        let update_status = self
            .update_notice
            .map_or(UpdateStatus::NotAsked, UpdateStatus::Available);
        let settings = cx.new(|cx| SettingsWindow {
            app,
            app_window: window.window_handle(),
            window: None,
            app_window_closed: None,
            focus: cx.focus_handle(),
            tab,
            shortcuts_scroll: ScrollHandle::new(),
            choosing_folder: false,
            update_status,
            status: None,
        });
        self.settings_window = settings.downgrade();

        let display = window.display(cx);
        let screen = display
            .as_ref()
            .map_or_else(|| window.bounds(), |d| d.visible_bounds());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(settings_bounds(
                window.bounds(),
                screen,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Settings".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            is_resizable: false,
            is_minimizable: false,
            display_id: display.map(|d| d.id()),
            window_background: Theme::of(cx).window_background_appearance(),
            ..Default::default()
        };
        let owner = self.parent_hwnd;
        let opening = cx.open_window(options, move |window, cx| {
            settings.update(cx, |view, cx| view.attach(owner, window, cx));
            settings
        });
        cx.spawn(async move |this, cx| {
            if let Err(err) = opening.await {
                let _ = this.update(cx, |app, cx| {
                    app.set_persistent_status(format!("Settings could not open: {err}"), true);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl SettingsWindow {
    fn attach(&mut self, owner_hwnd: isize, window: &mut Window, cx: &mut Context<Self>) {
        let this = window.window_handle();
        self.window = Some(this);
        window.focus(&self.focus, cx);
        keep_frame_in_theme(window, cx);
        // Shear quits when its last window closes, so this one must not stay behind.
        let app_window = self.app_window.window_id();
        self.app_window_closed = Some(cx.on_window_closed(move |cx, closed| {
            if closed == app_window {
                let _ = this.update(cx, |_, window, _| window.remove_window());
            }
        }));
        let hwnd = extract_win32_hwnd(window);
        apply_window_icon(hwnd);
        set_window_owner(hwnd, owner_hwnd);
    }

    fn change(&self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Settings)) {
        let _ = self.app.update(cx, |app, cx| {
            let mut next = app.settings.clone();
            edit(&mut next);
            app.change_settings(next, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn choose_folder(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.choosing_folder {
            return;
        }
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let start = match &app.read(cx).settings.export_folder {
            ExportFolder::Fixed(dir) => Some(dir.clone()),
            _ => app.read(cx).last_export_dir.clone(),
        };
        self.choosing_folder = true;
        let owner = extract_win32_hwnd(window);
        cx.spawn(async move |this, cx| {
            let bg = cx.background_executor().clone();
            let picked = run_on_sta_thread(&bg, "shear-choose-folder", move || {
                choose_folder_dialog(owner, start.as_deref())
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.folder_picked(picked.unwrap_or(Ok(None)), cx);
            });
        })
        .detach();
    }

    fn folder_picked(
        &mut self,
        picked: Result<Option<PathBuf>, PlatformError>,
        cx: &mut Context<Self>,
    ) {
        self.choosing_folder = false;
        match picked {
            Ok(Some(dir)) => self.change(cx, |s| s.export_folder = ExportFolder::Fixed(dir)),
            Ok(None) => {}
            Err(err) => self.set_status(format!("Folder dialog failed: {err}"), true, cx),
        }
    }

    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.update_status == UpdateStatus::Checking {
            return;
        }
        let Ok(check) = self
            .app
            .update(cx, |app, cx| app.ask_for_latest_release(cx))
        else {
            return;
        };
        self.update_status = UpdateStatus::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |view, cx| {
                view.update_status = result.into();
                cx.notify();
            });
        })
        .detach();
    }

    fn save_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let (scale_pct, window_size) = self
            .app_window
            .update(cx, |_, window, _| {
                let size = window.viewport_size();
                (
                    (window.scale_factor() * 100.0).round() as u32,
                    (f32::from(size.width), f32::from(size.height)),
                )
            })
            .ok()
            .unzip();
        let report = app.read(cx).diagnostics_context(scale_pct, window_size);
        let target = diagnostics::default_diagnostics_report_path();
        let saved = diagnostics::write_diagnostics_report(&target, &report);
        self.show_report_saved(&saved, cx);
        if let Ok(path) = saved {
            let bg = cx.background_executor().clone();
            cx.spawn(async move |_, _| {
                let _ = run_on_sta_thread(&bg, "shear-reveal-diag", move || {
                    reveal_in_explorer(&[path])
                })
                .await;
            })
            .detach();
        }
    }

    fn show_report_saved(&mut self, saved: &Result<PathBuf, String>, cx: &mut Context<Self>) {
        match saved {
            Ok(path) => self.set_status(format!("Saved {}", file_display_name(path)), false, cx),
            Err(err) => self.set_status(format!("Diagnostics failed: {err}"), true, cx),
        }
    }

    fn set_status(&mut self, line: String, is_error: bool, cx: &mut Context<Self>) {
        self.status = Some(FooterStatus { line, is_error });
        cx.notify();
    }

    fn render_general(
        &self,
        theme: &Theme,
        window: &Window,
        settings: &Settings,
        folder_missing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus_ring = theme.focus_ring_shadows();
        let theme_choice = segmented_choice(
            "set-theme",
            theme,
            24.0,
            2.0,
            Theme::TEXT_SM,
            false,
            &focus_ring,
            ThemeChoice::ALL
                .map(|choice| SegChoice::new(choice, choice.label()))
                .into(),
            Some(settings.theme),
            cx,
            |this, choice, _, cx| this.change(cx, |s| s.theme = choice),
        );
        let jump_step = segmented_choice(
            "set-jump",
            theme,
            24.0,
            2.0,
            Theme::TEXT_SM,
            false,
            &focus_ring,
            JumpStep::ALL
                .map(|step| SegChoice::new(step, step.label()))
                .into(),
            Some(settings.jump_step),
            cx,
            |this, step, _, cx| this.change(cx, |s| s.jump_step = step),
        );
        let export_folder = segmented_choice(
            "set-folder",
            theme,
            24.0,
            2.0,
            Theme::TEXT_SM,
            false,
            &focus_ring,
            vec![
                SegChoice::new(FolderChoice::LastUsed, "Last folder"),
                SegChoice::new(FolderChoice::NextToSource, "Next to source"),
                SegChoice::new(FolderChoice::Choose, "Choose…"),
            ],
            Some(FolderChoice::from(&settings.export_folder)),
            cx,
            |this, choice, window, cx| match choice {
                FolderChoice::LastUsed => {
                    this.change(cx, |s| s.export_folder = ExportFolder::LastUsed);
                }
                FolderChoice::NextToSource => {
                    this.change(cx, |s| s.export_folder = ExportFolder::NextToSource);
                }
                FolderChoice::Choose => this.choose_folder(window, cx),
            },
        );
        let row = |label, control| labeled_row(theme, ROW_HEIGHT, LABEL_WIDTH, label, control);
        let section = |label| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(section_label(theme, label).h(px(20.0)))
        };

        div()
            .debug_selector(|| "settings-general".into())
            .flex_1()
            .min_h_0()
            .px(px(PAD_X))
            .py(px(16.0))
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(section("Appearance").child(row("Theme", theme_choice)))
            .child(section("Playback").child(row("Jump step", jump_step)))
            .child(
                section("Export")
                    .child(row("Save exports to", export_folder))
                    .when_some(fixed_folder(settings), |el, dir| {
                        el.child(self.render_fixed_folder(theme, window, dir, folder_missing, cx))
                    })
                    .child(switch_row(
                        "settings-strip-row",
                        theme,
                        "Always strip metadata & GPS",
                        settings.strip_metadata,
                        cx,
                        |s| s.strip_metadata = !s.strip_metadata,
                    )),
            )
            .child(
                section("Updates")
                    .child(row("Version", self.render_version(theme, cx)))
                    .child(self.render_update_status(theme))
                    .child(switch_row(
                        "settings-updates-row",
                        theme,
                        "Check automatically, at most once a day",
                        settings.check_for_updates,
                        cx,
                        |s| s.check_for_updates = !s.check_for_updates,
                    )),
            )
            .into_any_element()
    }

    fn render_version(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let small =
            |button: Stateful<Div>| button.h(px(24.0)).px(px(8.0)).text_size(px(Theme::TEXT_SM));
        // Stays a button while it waits, so the keyboard focus stays on it.
        let checking = self.update_status == UpdateStatus::Checking;
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(Theme::TEXT_SM))
                    .text_color(theme.text)
                    .child(Version::CURRENT.to_string()),
            )
            .when_some(self.newer_version(), |el, latest| {
                el.child(
                    small(button(
                        "update-open",
                        theme,
                        "View release",
                        ButtonStyle::Prominent,
                    ))
                    .debug_selector(|| "update-open".into())
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&latest.release_url()))),
                )
            })
            .child(
                small(button(
                    "update-check",
                    theme,
                    "Check for updates",
                    ButtonStyle::Secondary,
                ))
                .debug_selector(|| "update-check".into())
                .when(checking, |el| el.opacity(0.55))
                .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(cx))),
            )
    }

    fn newer_version(&self) -> Option<Version> {
        match self.update_status {
            UpdateStatus::Available(latest) => Some(latest),
            _ => None,
        }
    }

    fn render_update_status(&self, theme: &Theme) -> impl IntoElement {
        let line = self.update_status.line();
        let selector = format!("update-status:{line}");
        div()
            .debug_selector(move || selector.clone())
            .pl(px(LABEL_WIDTH + SHEET_COL_GAP))
            .pb(px(4.0))
            .whitespace_nowrap()
            .text_size(px(Theme::TEXT_SM))
            .text_color(match self.update_status {
                UpdateStatus::NotAsked => theme.text_faint,
                UpdateStatus::Checking => theme.text_muted,
                UpdateStatus::UpToDate => theme.success_muted,
                UpdateStatus::Available(_) => theme.text,
                UpdateStatus::Failed(_) => theme.danger_muted,
            })
            .child(line)
    }

    fn render_fixed_folder(
        &self,
        theme: &Theme,
        window: &Window,
        dir: &Path,
        missing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let full = dir.display().to_string();
        let text_w = px(CONTROL_WIDTH - FOLDER_ROW_CHROME);
        let shown = fit_tail_path_to_width(
            window,
            TextSpec::new(&theme.font_mono, px(Theme::TEXT_SM), FontWeight::NORMAL),
            &full,
            '\\',
            text_w,
        );
        let selector = format!("settings-folder:{shown}");
        let focus_ring = theme.focus_ring_shadows();
        let (hover_bg, press_bg) = (theme.element_hover, theme.element_active);
        let hover_fg = theme.text;
        div()
            .pl(px(LABEL_WIDTH + SHEET_COL_GAP))
            .pb(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .id("settings-folder")
                    .group("settings-folder")
                    .debug_selector(|| "settings-folder".into())
                    .h(px(26.0))
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .rounded(px(Theme::button_radius()))
                    .bg(theme.surface_card)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(press_bg))
                    .focus_visible(move |s| s.shadow(focus_ring.clone()))
                    .tooltip(tooltip(full, None))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx)))
                    .child(icon(Glyph::FolderOpen, 13.0, theme.text_muted))
                    .child(
                        div()
                            .debug_selector(move || selector.clone())
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(Theme::TEXT_SM))
                            .text_color(theme.text)
                            .child(shown),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(Theme::TEXT_XS))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_muted)
                            .group_hover("settings-folder", move |s| s.text_color(hover_fg))
                            .px(px(4.0))
                            .child("Change"),
                    ),
            )
            .when(missing, |el| {
                el.child(
                    div()
                        .debug_selector(|| "settings-folder-missing".into())
                        .text_size(px(Theme::TEXT_SM))
                        .text_color(theme.warning)
                        .child("Folder not found, using the source's folder"),
                )
            })
    }

    fn render_shortcuts(&self, theme: &Theme) -> AnyElement {
        let key = |token: &ShortcutToken| match *token {
            ShortcutToken::Key(key) => kbd(theme, key),
            ShortcutToken::Gesture(gesture) => div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(Theme::TEXT_SM))
                .text_color(theme.text_muted)
                .child(gesture),
            ShortcutToken::Sep(sep) => div()
                .flex_none()
                .px(px(0.5))
                .text_size(px(Theme::TEXT_KBD))
                .text_color(theme.text_faint)
                .child(sep),
        };
        let row = |&(label, show_pin_icon, tokens): &ShortcutRow| {
            div()
                .debug_selector(move || format!("shortcuts-row:{label}"))
                .h(px(LIST_ROW_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.0))
                .whitespace_nowrap()
                .text_size(px(Theme::TEXT_SM))
                .text_color(theme.text_muted)
                .child(label)
                .when(show_pin_icon, |row| {
                    row.child(icon(Glyph::DiamondFilled, 10.0, theme.marker_pin))
                })
                .child(div().flex_1())
                .children(tokens.iter().map(key))
        };
        let groups = SHORTCUT_GROUPS.iter().enumerate().map(|(idx, rows)| {
            div()
                .flex_none()
                .flex()
                .flex_col()
                .when(idx > 0, |el| {
                    el.mt(px(LIST_DIVIDER_GAP))
                        .pt(px(LIST_DIVIDER_GAP))
                        .border_t_1()
                        .border_color(theme.border_faint)
                })
                .children(rows.iter().map(row))
        });
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                div()
                    .id("shortcuts-scroll")
                    .debug_selector(|| "shortcuts-scroll".into())
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.shortcuts_scroll)
                    .px(px(PAD_X))
                    .py(px(LIST_PADDING))
                    .flex()
                    .flex_col()
                    .children(groups),
            )
            .child(inspector_scroll_chrome(
                theme,
                self.shortcuts_scroll.clone(),
                false,
            ))
            .into_any_element()
    }

    fn render_footer(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "settings-footer".into())
            .flex_none()
            .h(px(FOOTER_HEIGHT))
            .px(px(PAD_X))
            .border_t_1()
            .border_color(theme.border_faint)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .text_size(px(Theme::TEXT_XS))
                    .line_height(px(14.0))
                    .text_color(theme.text_faint)
                    .child(format!("Shear v{}", diagnostics::app_version()))
                    .when_some(self.status.as_ref(), |el, status| {
                        let line = status.line.clone();
                        el.child(
                            div()
                                .id("settings-status")
                                .debug_selector(move || format!("settings-status:{line}"))
                                .truncate()
                                .text_color(if status.is_error {
                                    theme.danger_muted
                                } else {
                                    theme.text_muted
                                })
                                .tooltip(tooltip(status.line.clone(), None))
                                .child(status.line.clone()),
                        )
                    }),
            )
            .child(
                button(
                    "save-diagnostics-btn",
                    theme,
                    "Save diagnostics",
                    ButtonStyle::Secondary,
                )
                .debug_selector(|| "save-diagnostics-btn".into())
                .h(px(24.0))
                .px(px(8.0))
                .text_size(px(Theme::TEXT_XS))
                .on_click(cx.listener(|this, _, _, cx| this.save_diagnostics(cx))),
            )
    }
}

fn fixed_folder(settings: &Settings) -> Option<&Path> {
    match &settings.export_folder {
        ExportFolder::Fixed(dir) => Some(dir),
        ExportFolder::LastUsed | ExportFolder::NextToSource => None,
    }
}

fn switch_row(
    id: &'static str,
    theme: &Theme,
    label: &'static str,
    on: bool,
    cx: &mut Context<SettingsWindow>,
    flip: fn(&mut Settings),
) -> impl IntoElement {
    let focus_ring = theme.focus_ring_shadows();
    let (hover_bg, press_bg) = (theme.element_hover, theme.element_active);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .mx(px(-4.0))
        .h(px(ROW_HEIGHT))
        .px(px(4.0))
        .rounded(px(Theme::control_radius()))
        .border_1()
        .border_color(transparent_black())
        .flex()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .tab_index(0)
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(press_bg))
        .focus_visible(move |s| s.shadow(focus_ring.clone()))
        .on_click(cx.listener(move |this, _, _, cx| this.change(cx, flip)))
        .child(
            div()
                .text_size(px(Theme::TEXT_SM))
                .text_color(theme.text_muted)
                .child(label),
        )
        .child(toggle((ElementId::from(id), "toggle"), theme, on, false).tab_stop(false))
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        let settings = app.read(cx).settings.clone();
        let folder_missing = fixed_folder(&settings).is_some() && app.read(cx).export_dir.is_none();
        let tabs = [
            ("settings-tab-general", SettingsTab::General, "General"),
            (
                "settings-tab-shortcuts",
                SettingsTab::Shortcuts,
                "Shortcuts",
            ),
        ]
        .map(|(id, tab, label)| {
            nav_tab(id, &theme, label, tab == self.tab)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    cx.notify();
                }))
        });
        let body = match self.tab {
            SettingsTab::General => {
                self.render_general(&theme, window, &settings, folder_missing, cx)
            }
            SettingsTab::Shortcuts => self.render_shortcuts(&theme),
        };

        div()
            .size_full()
            .track_focus(&self.focus)
            .bg(theme.surface)
            .text_color(theme.text)
            .font_family(theme.font_sans.clone())
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|_, ev: &KeyDownEvent, window, cx| {
                let mods = ev.keystroke.modifiers;
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                match (mods.shift, ev.keystroke.key.as_str()) {
                    (false, "escape") => window.remove_window(),
                    (false, "tab") => window.focus_next(cx),
                    (true, "tab") => window.focus_prev(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_none()
                    .h(px(Theme::TITLEBAR_HEIGHT))
                    .border_b_1()
                    .border_color(theme.border_faint)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id("settings-drag-grip")
                            .flex_1()
                            .h_full()
                            .pl(px(PAD_X))
                            .flex()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .text_size(px(Theme::TEXT_MD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(window_close_button(&theme)),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(Theme::INSPECTOR_NAV_HEIGHT))
                    .px(px(PAD_X - 4.0))
                    .border_b_1()
                    .border_color(theme.border_faint)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children(tabs),
            )
            .child(body)
            .child(self.render_footer(&theme, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext,
        WindowAppearance,
    };

    use shear_domain::FrameIndex;

    use super::*;
    use crate::prefs::UserPrefs;
    use crate::tests::test_editor;

    fn open(
        app: &Entity<ShearApp>,
        tab: SettingsTab,
        cx: &mut VisualTestContext,
    ) -> VisualTestContext {
        cx.update(|window, cx| app.update(cx, |app, cx| app.open_settings(tab, window, cx)));
        opened(app, cx)
    }

    fn opened(app: &Entity<ShearApp>, cx: &mut VisualTestContext) -> VisualTestContext {
        cx.run_until_parked();
        let window = view(app, cx)
            .read_with(cx, |view, _| view.window)
            .expect("the settings window opened");
        let settings = VisualTestContext::from_window(window, cx);
        settings.run_until_parked();
        settings
    }

    fn view(app: &Entity<ShearApp>, cx: &VisualTestContext) -> Entity<SettingsWindow> {
        app.read_with(cx, |app, _| app.settings_window.upgrade())
            .expect("settings are open")
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not shown"))
            .center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    fn settings(app: &Entity<ShearApp>, cx: &VisualTestContext) -> Settings {
        app.read_with(cx, |app, _| app.settings.clone())
    }

    #[gpui::test]
    fn the_gear_and_keys_share_one_window(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        cx.run_until_parked();
        click(cx, "btn-settings");
        let mut settings = opened(&app, cx);
        assert_eq!(cx.windows().len(), 2);
        assert!(settings.debug_bounds("settings-general").is_some());

        cx.simulate_keystrokes("?");
        settings.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        assert!(settings.debug_bounds("shortcuts-scroll").is_some());
        assert!(settings.debug_bounds("settings-general").is_none());

        cx.simulate_keystrokes("ctrl-,");
        settings.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        assert!(settings.debug_bounds("settings-general").is_some());
        click(&mut settings, "settings-tab-shortcuts");
        assert!(settings.debug_bounds("shortcuts-scroll").is_some());

        settings.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "Escape closes only the settings");
        cx.simulate_keystrokes("?");
        let mut reopened = opened(&app, cx);
        assert!(reopened.debug_bounds("shortcuts-scroll").is_some());
    }

    #[gpui::test]
    fn opening_twice_before_the_window_shows_still_makes_one(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_settings(SettingsTab::General, window, cx);
                app.open_settings(SettingsTab::Shortcuts, window, cx);
            });
        });
        let mut settings = opened(&app, cx);
        assert_eq!(cx.windows().len(), 2);
        assert!(settings.debug_bounds("shortcuts-scroll").is_some());
    }

    #[gpui::test]
    fn the_gear_shows_without_a_file(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        app.update(cx, |app, cx| {
            app.close_preview();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("btn-undo").is_none(), "no file is open");
        click(cx, "btn-settings");
        assert_eq!(cx.windows().len(), 2);
    }

    #[gpui::test]
    fn settings_never_outlive_the_app_window(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        open(&app, SettingsTab::General, cx);
        assert_eq!(cx.windows().len(), 2);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn every_shortcut_fits_and_a_short_window_scrolls(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut settings = open(&app, SettingsTab::Shortcuts, cx);
        let scroll = view(&app, cx).read_with(cx, |view, _| view.shortcuts_scroll.clone());
        let list = settings.debug_bounds("shortcuts-scroll").unwrap();
        for row in SHORTCUT_GROUPS.iter().copied().flatten() {
            let selector: &'static str = format!("shortcuts-row:{}", row.0).leak();
            let bounds = settings.debug_bounds(selector).unwrap();
            assert!(
                list.contains(&bounds.origin) && list.contains(&bounds.bottom_right()),
                "{selector} {bounds:?} outside {list:?}"
            );
        }
        assert_eq!(scroll.max_offset().y, px(0.0));

        settings.simulate_resize(size(px(WINDOW_WIDTH), px(480.0)));
        settings.run_until_parked();
        assert!(scroll.max_offset().y > px(0.0));
        let footer = settings.debug_bounds("settings-footer").unwrap();
        assert_eq!(footer.bottom(), px(480.0), "the footer stays in view");
    }

    #[test]
    fn the_window_centers_on_the_app_and_stays_on_screen() {
        let screen = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1040.0)));
        let app = Bounds::new(point(px(300.0), px(100.0)), size(px(1280.0), px(800.0)));
        let centered = settings_bounds(app, screen);
        assert_eq!(centered.size, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)));
        assert_eq!(centered.center(), app.center());

        let half_off = Bounds::new(point(px(1700.0), px(700.0)), app.size);
        assert_eq!(
            settings_bounds(half_off, screen).bottom_right(),
            screen.bottom_right()
        );

        let short = Bounds::new(point(px(-1366.0), px(0.0)), size(px(1366.0), px(600.0)));
        let fitted = settings_bounds(app, short);
        assert_eq!(fitted.size.height, px(600.0));
        assert_eq!(fitted.right(), short.right());
    }

    #[gpui::test]
    fn the_theme_follows_the_choice_and_windows_only_on_system(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        let is_dark = |cx: &mut VisualTestContext| cx.read_global::<Theme, _>(|t, _| t.is_dark);
        let windows_turns = |cx: &mut VisualTestContext, appearance| {
            app.update(cx, |app, cx| app.apply_theme(appearance, cx));
            cx.run_until_parked();
        };
        windows_turns(cx, WindowAppearance::Light);
        assert!(is_dark(cx), "Dark stays dark on a light Windows");

        click(&mut window, "set-theme-1");
        assert!(!is_dark(cx));
        windows_turns(cx, WindowAppearance::Dark);
        assert!(!is_dark(cx), "Light stays light on a dark Windows");

        // The test platform reports a light system.
        click(&mut window, "set-theme-2");
        assert!(is_dark(cx));
        click(&mut window, "set-theme-0");
        assert!(!is_dark(cx));
        windows_turns(cx, WindowAppearance::Dark);
        assert!(is_dark(cx));
    }

    #[gpui::test]
    fn the_jump_step_moves_every_jump_control(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut settings = open(&app, SettingsTab::General, cx);
        for (selector, seconds) in [
            ("set-jump-0", 1.0),
            ("set-jump-2", 10.0),
            ("set-jump-3", 30.0),
            ("set-jump-1", 5.0),
        ] {
            click(&mut settings, selector);
            app.update(cx, |app, _| {
                app.duration_sec = 60.0;
                app.playhead_sec = 31.0;
            });
            cx.simulate_keystrokes("left");
            assert_eq!(app.read_with(cx, |app, _| app.playhead_sec), 31.0 - seconds);
            cx.simulate_keystrokes("right");
            assert_eq!(app.read_with(cx, |app, _| app.playhead_sec), 31.0);

            click(cx, "btn-jump-back");
            assert_eq!(app.read_with(cx, |app, _| app.playhead_sec), 31.0 - seconds);
            click(cx, "btn-jump-forward");
            assert_eq!(app.read_with(cx, |app, _| app.playhead_sec), 31.0);
        }
    }

    #[gpui::test]
    fn alt_arrows_jump_a_tenth_of_the_visible_timeline(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let frame_sec = app.read_with(cx, |app, _| 1.0 / app.estimated_fps());
        for (zoom, step) in [(1.0, 1.2), (4.0, 0.3), (64.0, frame_sec)] {
            for paused in [false, true] {
                app.update(cx, |app, _| {
                    app.viewport.zoom = zoom;
                    app.playhead_sec = 6.0;
                    app.is_paused = paused;
                });
                for (key, expected) in [("alt-right", 6.0 + step), ("alt-left", 6.0)] {
                    cx.simulate_keystrokes(key);
                    let (playhead, is_paused) =
                        app.read_with(cx, |app, _| (app.playhead_sec, app.is_paused));
                    assert!(
                        (playhead - expected).abs() < 1e-9,
                        "{key} at {zoom}x: {playhead}, not {expected}"
                    );
                    assert_eq!(is_paused, paused);
                }
            }
        }
    }

    #[gpui::test]
    fn arrows_jump_without_pausing_and_comma_and_period_step_a_frame(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let state =
            |cx: &VisualTestContext| app.read_with(cx, |app, _| (app.playhead_sec, app.is_paused));
        for paused in [false, true] {
            app.update(cx, |app, _| {
                app.playhead_sec = 6.0;
                app.is_paused = paused;
            });
            cx.simulate_keystrokes("right");
            assert_eq!(state(cx), (11.0, paused));
            cx.simulate_keystrokes("left left");
            assert_eq!(state(cx), (1.0, paused));
        }

        for (key, expected) in [(".", FrameIndex(121)), (",", FrameIndex(119))] {
            app.update(cx, |app, _| {
                app.seek_to_frame(FrameIndex(120));
                app.is_paused = false;
            });
            cx.simulate_keystrokes(key);
            let frame = app.read_with(cx, |app, _| app.current_frame_index());
            assert_eq!(frame, expected, "{key}");
            assert!(state(cx).1, "stepping a frame pauses");
        }
    }

    #[gpui::test]
    fn always_strip_sets_the_open_file_and_merge_and_later_ones(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let dir = tempfile::tempdir().unwrap();
        let clips = ["a.mp4", "b.mp4"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"").unwrap();
            path
        });
        let strips = |cx: &VisualTestContext| {
            app.read_with(cx, |app, _| {
                let queue = app.merge_queue.as_ref().map(|queue| queue.strip_metadata);
                (app.strip_metadata, queue)
            })
        };
        let mut window = open(&app, SettingsTab::General, cx);
        click(&mut window, "settings-strip-row");
        assert!(settings(&app, cx).strip_metadata);
        assert_eq!(strips(cx), (true, None));

        app.update(cx, |app, _| {
            app.set_strip_metadata(false);
            assert!(
                app.settings.strip_metadata,
                "a file's toggle is its own choice"
            );
            app.open_media(clips[0].clone());
            assert!(app.strip_metadata, "the next file starts from the setting");
            app.enqueue_merge_paths(clips.to_vec());
        });
        assert_eq!(strips(cx), (true, Some(true)));

        click(&mut window, "settings-strip-row");
        assert_eq!(strips(cx), (false, Some(false)));
    }

    #[gpui::test]
    fn always_strip_leaves_a_running_export_alone(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        let _job = app.update(cx, |app, _| crate::tests::simulate_export(app, false));
        click(&mut window, "settings-strip-row");
        assert!(settings(&app, cx).strip_metadata);
        assert!(!app.read_with(cx, |app, _| app.strip_metadata));
    }

    #[gpui::test]
    fn exports_go_to_the_chosen_folder(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let dir = tempfile::tempdir().unwrap();
        let [source_dir, last, fixed] = ["source", "last", "fixed"].map(|name| {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            path
        });
        let clip = source_dir.join("clip.mp4");
        std::fs::write(&clip, b"").unwrap();
        app.update(cx, |app, _| {
            app.record_export_dir(&[last.join("done.mp4")]);
            app.open_media(clip.clone());
        });
        let planned = |cx: &VisualTestContext| {
            let path = app.read_with(cx, |app, _| app.planned_output_path());
            path.unwrap().parent().unwrap().to_path_buf()
        };
        let mut window = open(&app, SettingsTab::General, cx);
        assert_eq!(planned(cx), last);
        click(&mut window, "set-folder-1");
        assert_eq!(planned(cx), source_dir);
        assert!(window.debug_bounds("settings-folder").is_none());

        let pick = |cx: &mut VisualTestContext, picked| {
            view(&app, cx).update(cx, |view, cx| view.folder_picked(picked, cx));
            cx.run_until_parked();
        };
        pick(cx, Ok(None));
        assert_eq!(settings(&app, cx).export_folder, ExportFolder::NextToSource);
        pick(cx, Ok(Some(fixed.clone())));
        assert_eq!(planned(cx), fixed);
        window.run_until_parked();
        assert!(window.debug_bounds("settings-folder").is_some());
        assert!(window.debug_bounds("settings-folder-missing").is_none());

        app.update(cx, |app, _| {
            app.record_export_dir(&[source_dir.join("done.mp4")]);
            assert_eq!(app.last_export_dir.as_deref(), Some(source_dir.as_path()));
        });
        assert_eq!(planned(cx), fixed);
        app.update(cx, |app, _| {
            app.planned_export_path = Some(last.join("mine.mp4"));
        });
        assert_eq!(planned(cx), last);

        std::fs::remove_dir(&fixed).unwrap();
        app.update(cx, |app, _| app.open_media(clip.clone()));
        assert_eq!(planned(cx), source_dir);
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        assert!(window.debug_bounds("settings-folder-missing").is_some());

        click(&mut window, "set-folder-0");
        assert_eq!(planned(cx), source_dir, "the last export went there");
    }

    #[gpui::test]
    fn an_open_merge_queue_follows_the_export_folder(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let dir = tempfile::tempdir().unwrap();
        let [last, fixed] = ["last", "fixed"].map(|name| {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            path
        });
        let clips = ["a.mp4", "b.mp4"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"").unwrap();
            path
        });
        app.update(cx, |app, _| {
            app.record_export_dir(&[last.join("done.mp4")]);
            app.enqueue_merge_paths(clips.to_vec());
        });
        let output_dir = |cx: &VisualTestContext| {
            app.read_with(cx, |app, _| {
                let queue = app.merge_queue.as_ref().unwrap();
                let output = queue.resolved_output_path().unwrap();
                output.parent().unwrap().to_path_buf()
            })
        };
        let mut window = open(&app, SettingsTab::General, cx);
        assert_eq!(output_dir(cx), last);
        view(&app, cx).update(cx, |view, cx| {
            view.folder_picked(Ok(Some(fixed.clone())), cx);
        });
        assert_eq!(output_dir(cx), fixed);
        click(&mut window, "set-folder-1");
        assert_eq!(output_dir(cx), dir.path());

        app.update(cx, |app, _| {
            app.merge_queue.as_mut().unwrap().planned_output = Some(last.join("mine.mp4"));
        });
        click(&mut window, "set-folder-0");
        assert_eq!(output_dir(cx), last, "a hand-picked output stays");
    }

    #[gpui::test]
    fn tab_reaches_every_control_and_space_and_enter_use_it(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        let press = |cx: &mut VisualTestContext, keys: &'static str| {
            for key in keys.split(' ') {
                cx.simulate_keystrokes(key);
                let keystroke = Keystroke::parse(key).unwrap();
                cx.simulate_event(KeyUpEvent { keystroke });
            }
            cx.run_until_parked();
        };
        press(&mut window, "tab tab tab tab enter");
        assert_eq!(settings(&app, cx).theme, ThemeChoice::Light);
        press(&mut window, "tab tab space");
        assert_eq!(settings(&app, cx).jump_step, JumpStep::One);
        press(&mut window, "tab tab enter");
        assert_eq!(settings(&app, cx).jump_step, JumpStep::Ten);
        press(&mut window, "tab tab tab enter");
        assert_eq!(settings(&app, cx).export_folder, ExportFolder::NextToSource);
        press(&mut window, "tab tab space");
        assert!(settings(&app, cx).strip_metadata);
        press(&mut window, "shift-tab shift-tab shift-tab enter");
        assert_eq!(settings(&app, cx).export_folder, ExportFolder::LastUsed);

        let requests = crate::updates::tests::answer_with(&app, cx, Ok(Version::CURRENT));
        press(&mut window, "tab tab tab tab enter");
        assert_eq!(requests.count(), 1);
        press(&mut window, "enter");
        assert_eq!(requests.count(), 2, "the button keeps the focus");
        press(&mut window, "tab space");
        assert!(settings(&app, cx).check_for_updates);
    }

    #[gpui::test]
    fn the_button_reports_every_outcome_in_place(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        let shows = |cx: &mut VisualTestContext, line: &str| {
            let selector: &'static str = format!("update-status:{line}").leak();
            cx.debug_bounds(selector)
        };
        assert!(shows(&mut window, "Asks GitHub for the latest version").is_some());
        let button = window.debug_bounds("update-check").unwrap();
        let switch = window.debug_bounds("settings-updates-row").unwrap();

        let newer = Version::parse("999.10.2").unwrap();
        let older = Version::parse("0.0.1").unwrap();
        for (result, line) in [
            (Ok(Version::CURRENT), "Shear is up to date"),
            (Ok(older), "Shear is up to date"),
            (Ok(newer), "Version 999.10.2 is available"),
            (
                Err(CheckError::Unreachable),
                "Couldn't check: GitHub can't be reached",
            ),
            (
                Err(CheckError::Status(403)),
                "Couldn't check: GitHub returned error 403",
            ),
            (
                Err(CheckError::UnexpectedAnswer),
                "Couldn't check: unexpected answer from GitHub",
            ),
        ] {
            let requests = crate::updates::tests::answer_with(&app, cx, result);
            click(&mut window, "update-check");
            assert_eq!(requests.count(), 1, "{line}");
            let shown = shows(&mut window, line).unwrap_or_else(|| panic!("{line} is not shown"));
            assert!(shown.right() <= px(WINDOW_WIDTH - PAD_X), "{line} is cut");
            assert_eq!(
                window.debug_bounds("update-open").is_some(),
                result == Ok(newer),
                "{line}"
            );
            assert_eq!(window.debug_bounds("update-check"), Some(button), "{line}");
            assert_eq!(window.debug_bounds("settings-updates-row"), Some(switch));
        }
        assert!(app.read_with(cx, |app, _| app.update_notice.is_none()));
    }

    #[gpui::test]
    fn one_click_asks_once_and_says_it_is_checking(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        let requests = crate::updates::tests::answer_with(&app, cx, Ok(Version::CURRENT));
        view(&app, cx).update(cx, |view, cx| {
            view.update_status = UpdateStatus::Checking;
            cx.notify();
        });
        window.run_until_parked();
        assert!(window.debug_bounds("update-status:Checking…").is_some());
        click(&mut window, "update-check");
        assert_eq!(requests.count(), 0, "a check is already running");
    }

    #[gpui::test]
    fn an_available_version_opens_its_page(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        app.update(cx, |app, _| app.update_notice = Version::parse("999.0.0"));
        let mut window = open(&app, SettingsTab::General, cx);
        let shown = window.debug_bounds("update-status:Version 999.0.0 is available");
        assert!(shown.is_some(), "Settings know what the notice says");
        assert_eq!(cx.opened_url(), None);
        click(&mut window, "update-open");
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/coreyyy/Shear/releases/tag/v999.0.0")
        );
    }

    #[gpui::test]
    fn every_general_setting_fits_above_the_footer(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::General, cx);
        view(&app, cx).update(cx, |view, cx| {
            view.folder_picked(Ok(Some(r"X:\no\such\folder".into())), cx);
        });
        window.run_until_parked();
        assert!(window.debug_bounds("settings-folder-missing").is_some());
        let last = window.debug_bounds("settings-updates-row").unwrap();
        let footer = window.debug_bounds("settings-footer").unwrap();
        assert!(last.bottom() <= footer.top(), "{last:?} under {footer:?}");
    }

    #[gpui::test]
    fn changes_are_saved_and_start_the_next_session(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        app.update(cx, |app, _| {
            app.is_automated_run = false;
            app.prefs_path.clone_from(&file);
        });
        let mut window = open(&app, SettingsTab::General, cx);
        click(&mut window, "set-theme-1");
        click(&mut window, "set-jump-2");
        click(&mut window, "settings-strip-row");
        click(&mut window, "settings-updates-row");
        click(&mut window, "set-folder-1");
        let saved = UserPrefs::load_from_path(&file);
        assert_eq!(
            saved.settings,
            Settings {
                theme: ThemeChoice::Light,
                export_folder: ExportFolder::NextToSource,
                strip_metadata: true,
                jump_step: JumpStep::Ten,
                check_for_updates: true,
            }
        );

        let (next, cx) = cx.add_window_view(|window, cx| {
            ShearApp::new(window, cx, Path::new(""), None, vec![], saved.clone())
        });
        next.read_with(cx, |app, _| {
            assert_eq!(app.settings, saved.settings);
            assert!(app.strip_metadata);
        });
    }

    #[gpui::test]
    fn the_footer_says_what_became_of_the_report(cx: &mut TestAppContext) {
        let (app, cx) = test_editor(cx);
        let mut window = open(&app, SettingsTab::Shortcuts, cx);
        let button = window.debug_bounds("save-diagnostics-btn").unwrap();
        let report = |cx: &mut VisualTestContext, saved| {
            view(&app, cx).update(cx, |view, cx| view.show_report_saved(&saved, cx));
            cx.run_until_parked();
        };
        report(cx, Ok(PathBuf::from(r"C:\logs\report.txt")));
        window.run_until_parked();
        let saved = window.debug_bounds("settings-status:Saved report.txt");
        assert!(saved.is_some());

        let reason = "write diagnostics report: the disk is full and the path is far too long";
        report(cx, Err(reason.to_owned()));
        window.run_until_parked();
        let selector = format!("settings-status:Diagnostics failed: {reason}").leak();
        let failed = window.debug_bounds(selector).unwrap();
        assert!(
            failed.right() <= button.left(),
            "long text stays off the button"
        );
        click(&mut window, "settings-tab-general");
        assert_eq!(window.debug_bounds("save-diagnostics-btn"), Some(button));
        assert!(window.debug_bounds(selector).is_some());
    }
}
