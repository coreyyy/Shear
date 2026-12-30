//! The player bar shown over full screen video.
//!
//! The native video HWND covers anything GPUI draws inside its own window, so the bar is a
//! separate always-on-top GPUI window over the bottom of the full screen popup. It reads the
//! editor's playback and edit state, shows the edit state on its seek bar without letting the
//! user change it, and drives the same seek path as the main timeline.
//!
//! The window is taller than the bar: the transparent band above the bar holds the hover
//! preview. The host makes that band click-through, so it never takes clicks from the video.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Bounds, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Render, ScrollEvent, WeakEntity, Window,
    canvas, div, img, prelude::*, px,
};

use crate::icons::{Glyph, icon};
use crate::theme::Theme;
use crate::timeline::{TimelinePalette, render_seek_track_canvas};
use crate::ui_kit::{format_timecode, tooltip_over_video};
use crate::{ShearApp, step_volume_from_scroll};

/// The bar strip, sized for viewing from a distance: a control row above a seek row.
pub const PLAYER_BAR_HEIGHT: f32 = 8.0 + CONTROL_ROW_H + SEEK_ROW_H + 6.0;
const CONTROL_ROW_H: f32 = 64.0;
const SEEK_ROW_H: f32 = 40.0;
/// A control button in the bar's transport row.
const CONTROL: f32 = 44.0;
const VOLUME_W: f32 = 132.0;
const SPEED_W: f32 = 84.0;
const CONTROL_GAP: f32 = 6.0;
const SIDE_GAP: f32 = 10.0;
const BAR_PAD_X: f32 = 20.0;
/// The centered transport: seven round controls, play with its margins, speed, and the gaps
/// between those nine children.
const CLUSTER_W: f32 = 7.0 * CONTROL + (PLAY_BUTTON + 8.0) + SPEED_W + 8.0 * CONTROL_GAP;

/// How the control row's side groups fit beside the centered transport on a bar `bar_w` wide.
/// The time readout drops its duration first, then shrinks; the volume group drops its slider
/// and keeps mute. The transport keeps its size, centered, and never overlaps either side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlRowFit {
    pub show_duration: bool,
    pub time_size: f32,
    pub show_volume_slider: bool,
}

#[must_use]
pub fn control_row_fit(bar_w: f32) -> ControlRowFit {
    let side_w = ((bar_w - 2.0 * BAR_PAD_X - CLUSTER_W) * 0.5).max(0.0) - SIDE_GAP;
    // Monospace digits run about 0.6 of the font size; "00:00:00.000 / 00:00:00.000" is 27.
    let fits = |chars: f32, size: f32| chars * size * 0.62 <= side_w;
    let show_duration = fits(27.0, 20.0);
    let time_size = if show_duration || fits(12.0, 20.0) {
        20.0
    } else {
        16.0
    };
    ControlRowFit {
        show_duration,
        time_size,
        show_volume_slider: CONTROL + SIDE_GAP + VOLUME_W <= side_w,
    }
}
/// The hover thumbnail's width as a share of the bar (screen) width.
const PREVIEW_WIDTH_SHARE: f32 = 0.16;
/// Room above the thumbnail's frame for the gap, timecode label, and margins.
const PREVIEW_CHROME_H: f32 = 64.0;

/// Height of the click-through band above the bar where the hover preview appears, sized for a
/// 16:9 thumbnail at `PREVIEW_WIDTH_SHARE` of `screen_w`.
#[must_use]
pub fn player_preview_band(screen_w: f32) -> f32 {
    screen_w * PREVIEW_WIDTH_SHARE * 9.0 / 16.0 + PREVIEW_CHROME_H
}

/// The thumbnail frame for a bar `bar_w` wide in a band `band_h` tall, keeping `aspect`.
#[must_use]
pub fn player_preview_size(bar_w: f32, band_h: f32, aspect: f32) -> (f32, f32) {
    let aspect = if aspect.is_finite() && aspect > 0.1 {
        aspect
    } else {
        16.0 / 9.0
    };
    let max_h = (band_h - PREVIEW_CHROME_H).max(60.0);
    let w = (bar_w * PREVIEW_WIDTH_SHARE).max(160.0);
    let h = w / aspect;
    if h > max_h {
        (max_h * aspect, max_h)
    } else {
        (w, h)
    }
}
const PLAY_BUTTON: f32 = 56.0;

/// What the transport row shows, read from the editor each frame.
struct ControlState {
    audition_loop: bool,
    previewing: bool,
    can_preview: bool,
    speed_label: &'static str,
    speed_is_default: bool,
    muted: bool,
    volume_fill: f32,
}

/// A round transport button. `active` tints it like the app window's toggled buttons; a
/// disabled button is dimmed and takes no clicks. Its selector carries the state for tests.
fn control(
    id: &'static str,
    theme: &Theme,
    glyph: Glyph,
    active: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let hover = theme.ink(0.16);
    let state = format!("{id}:{}", if active { "on" } else { "off" });
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .child(div().debug_selector(move || state.clone()).absolute())
        .flex_none()
        .size(px(CONTROL))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .when(active, |el| el.bg(theme.accent_strong.opacity(0.22)))
        .when(enabled, |el| {
            el.cursor_pointer().tab_index(0).hover(move |s| s.bg(hover))
        })
        .child(icon(
            glyph,
            22.0,
            if !enabled {
                theme.text_faint.opacity(0.45)
            } else if active {
                theme.accent_strong
            } else {
                theme.text
            },
        ))
}

fn fraction_in(track: Bounds<Pixels>, x: Pixels) -> f64 {
    let w = f32::from(track.size.width).max(1.0);
    f64::from(((f32::from(x) - f32::from(track.origin.x)) / w).clamp(0.0, 1.0))
}

pub struct PlayerBar {
    app: WeakEntity<ShearApp>,
    focus: FocusHandle,
    track: Rc<Cell<Bounds<Pixels>>>,
    volume_track: Rc<Cell<Bounds<Pixels>>>,
    scrubbing: bool,
    volume_dragging: bool,
}

impl PlayerBar {
    pub fn new(app: &Entity<ShearApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(app, |_, _, cx| cx.notify()).detach();
        // Alt+F4 or any other close of the bar leaves full screen, which then closes the bar,
        // so the bar never dies on its own. Spawned so the close message finishes first.
        let weak = app.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let weak = weak.clone();
            cx.spawn(async move |cx| {
                let _ = weak.update(cx, |a, cx| a.exit_full_screen(cx));
            })
            .detach();
            false
        });
        // Alt+Tab mid-drag never delivers the mouse release, so losing activation ends it.
        cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if !window.is_window_active() {
                this.finish_scrub(cx);
            }
        })
        .detach();
        Self {
            app: app.downgrade(),
            focus: cx.focus_handle(),
            track: Rc::new(Cell::new(Bounds::default())),
            volume_track: Rc::new(Cell::new(Bounds::default())),
            scrubbing: false,
            volume_dragging: false,
        }
    }

    fn with_app(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ShearApp, &mut Context<ShearApp>),
    ) {
        if let Some(app) = self.app.upgrade() {
            app.update(cx, f);
        }
    }

    /// Runs one of the editor's transport actions, the same one the app window's button runs.
    fn act(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut ShearApp)) {
        self.with_app(cx, |a, cx| {
            f(a);
            a.note_full_screen_activity(cx);
            cx.notify();
        });
    }

    fn finish_volume_drag(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.volume_dragging) {
            self.with_app(cx, |a, _| a.end_volume_drag());
        }
    }

    fn finish_scrub(&mut self, cx: &mut Context<Self>) {
        self.finish_volume_drag(cx);
        if std::mem::take(&mut self.scrubbing) {
            self.with_app(cx, |a, cx| {
                a.player_bar_end_scrub();
                cx.notify();
            });
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }
}

fn seconds_in(track: Bounds<Pixels>, x: Pixels, duration_sec: f64) -> f64 {
    let w = f32::from(track.size.width).max(1.0);
    let frac = ((f32::from(x) - f32::from(track.origin.x)) / w).clamp(0.0, 1.0);
    f64::from(frac) * duration_sec
}

impl Render for PlayerBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::over_video();
        let Some(app) = self.app.upgrade() else {
            return div().id("player-bar-root").size_full();
        };
        let track_bounds = self.track.get();
        let (playhead_sec, duration_sec, is_paused, opacity, restore_error, seek_data, preview) = {
            let a = app.read(cx);
            let hover_x = a
                .seek_hover_x()
                .map(px)
                .filter(|_| a.player_preview_enabled());
            let hovered = hover_x.is_some() || self.scrubbing;
            let preview = hover_x.map(|x| {
                let sec = seconds_in(track_bounds, x, a.duration_sec);
                (x, sec, a.player_bar_preview_thumb(sec))
            });
            (
                a.playhead_sec,
                a.duration_sec,
                a.is_paused,
                a.player_bar_opacity(),
                a.full_screen_restore_error().map(str::to_owned),
                a.seek_track_data(
                    TimelinePalette::from_theme(&theme),
                    hovered,
                    f32::from(track_bounds.size.width),
                ),
                preview,
            )
        };
        let jump_step = app.read(cx).settings.jump_step.label();
        let ctl = {
            let a = app.read(cx);
            ControlState {
                audition_loop: a.audition_loop,
                previewing: a.preview_mode.is_some(),
                can_preview: a.merge_queue.is_none(),
                speed_label: a.playback_speed.label(),
                speed_is_default: a.playback_speed.is_default(),
                muted: a.muted,
                volume_fill: if a.muted {
                    0.0
                } else {
                    (a.volume as f32).clamp(0.0, 1.0)
                },
            }
        };
        let volume_cell = Rc::clone(&self.volume_track);
        let track_cell = Rc::clone(&self.track);
        // This frame's size, not the last painted one, so a resize lays out correctly at once.
        let viewport = window.viewport_size();
        let root_w = f32::from(viewport.width);
        let band_h = f32::from(viewport.height) - PLAYER_BAR_HEIGHT;
        let aspect = app
            .read(cx)
            .media
            .as_ref()
            .filter(|m| m.video_width > 0 && m.video_height > 0)
            .map_or(16.0 / 9.0, |m| m.video_width as f32 / m.video_height as f32);
        let (preview_w, preview_h) = player_preview_size(root_w, band_h, aspect);
        let bar_bg = theme.bg.opacity(0.86);
        let fit = control_row_fit(root_w);
        let play_hover = theme.ink(0.16);

        div()
            .id("player-bar-root")
            .debug_selector(|| "player-bar-root".into())
            .size_full()
            .relative()
            .track_focus(&self.focus)
            // Space is always play/pause, like any video player. It is caught before a focused
            // control sees it, so no button activates on it and nothing toggles twice.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let mods = ev.keystroke.modifiers;
                if ev.keystroke.key == "space" && !mods.modified() {
                    this.act(cx, ShearApp::toggle_play_pause);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let key = ev.keystroke.key.clone();
                let mods = ev.keystroke.modifiers;
                if mods.platform {
                    return;
                }
                this.with_app(cx, |a, cx| {
                    if a.full_screen_key(mods.control, mods.shift, mods.alt, &key, cx) {
                        cx.notify();
                    }
                });
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.volume_dragging && ev.pressed_button == Some(MouseButton::Left) {
                    let frac = fraction_in(this.volume_track.get(), ev.position.x);
                    this.act(cx, move |a| a.set_volume_fraction(frac));
                } else if this.scrubbing && ev.pressed_button == Some(MouseButton::Left) {
                    let x = ev.position.x;
                    let track = this.track.get();
                    this.with_app(cx, move |a, cx| {
                        let sec = seconds_in(track, x, a.duration_sec);
                        a.set_seek_hover(Some((f32::from(x), sec)));
                        a.player_bar_scrub_to(sec);
                        cx.notify();
                    });
                } else {
                    // A release outside the bar (Alt+Tab mid-drag) never reaches it.
                    this.finish_scrub(cx);
                    this.with_app(cx, |a, cx| a.note_full_screen_activity(cx));
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_scrub(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.finish_scrub(cx)),
            )
            // A press on the fading bar brings it back, and still does what it was aimed at.
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.with_app(cx, |a, cx| a.note_full_screen_activity(cx));
            }))
            .opacity(opacity.unwrap_or(0.0))
            .when(opacity.is_some(), |root| {
                root.when_some(preview, |root, (x, sec, thumb)| {
                    let tc = format_timecode(sec);
                    let sel = format!("player-bar-preview-time:{tc}");
                    let left = (f32::from(x) - preview_w * 0.5)
                        .clamp(8.0, (root_w - preview_w - 8.0).max(8.0));
                    root.child(
                        div()
                            .debug_selector(|| "player-bar-preview".into())
                            .absolute()
                            .left(px(left))
                            .bottom(px(PLAYER_BAR_HEIGHT + 10.0))
                            .w(px(preview_w))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .debug_selector(|| "player-bar-preview-frame".into())
                                    .w(px(preview_w))
                                    .h(px(preview_h))
                                    .rounded(px(6.0))
                                    .overflow_hidden()
                                    .bg(theme.bg)
                                    .border_2()
                                    .border_color(theme.handle_active)
                                    .when_some(thumb, |frame, image| {
                                        frame.child(
                                            // Cached frames are squeezed to a fixed size; the box has the
                                            // source aspect, so filling it un-squeezes without a crop.
                                            img(image).size_full().object_fit(ObjectFit::Fill),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .debug_selector(move || sel.clone())
                                    .px(px(10.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(bar_bg)
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(tc),
                            ),
                    )
                })
                .child(
                    div()
                        .debug_selector(|| "player-bar".into())
                        .id("player-bar")
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(PLAYER_BAR_HEIGHT))
                        .px(px(BAR_PAD_X))
                        .pt(px(8.0))
                        .pb(px(6.0))
                        .flex()
                        .flex_col()
                        .bg(bar_bg)
                        .border_t_1()
                        .border_color(theme.border)
                        .text_color(theme.text)
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            let hovered = *hovered;
                            this.with_app(cx, move |a, cx| a.set_player_bar_hovered(hovered, cx));
                        }))
                        // Control row: time on the left, the transport centered, volume right.
                        .child(
                            div()
                                .w_full()
                                .h(px(CONTROL_ROW_H))
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .flex_basis(px(0.0))
                                        .min_w_0()
                                        .overflow_hidden()
                                        .pr(px(SIDE_GAP))
                                        .flex()
                                        .items_center()
                                        .gap(px(12.0))
                                        .child(
                                            div()
                                                .debug_selector(|| "player-bar-time".into())
                                                .flex_none()
                                                .flex()
                                                .whitespace_nowrap()
                                                .font_family(theme.font_mono.clone())
                                                .text_size(px(fit.time_size))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(format_timecode(playhead_sec))
                                                .when(fit.show_duration, |time| {
                                                    time.child(
                                                        div()
                                                            .text_color(theme.text_muted)
                                                            .font_weight(FontWeight::NORMAL)
                                                            .child(format!(
                                                                " / {}",
                                                                format_timecode(duration_sec)
                                                            )),
                                                    )
                                                }),
                                        )
                                        .when_some(restore_error, |row, message| {
                                            row.child(
                                                div()
                                                    .debug_selector(|| "player-bar-error".into())
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(Theme::TEXT_SM))
                                                    .text_color(theme.danger)
                                                    .child(message),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "player-bar-controls".into())
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(px(CONTROL_GAP))
                                        .child(
                                            control(
                                                "player-bar-loop",
                                                &theme,
                                                Glyph::Repeat,
                                                ctl.audition_loop,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                "Loop kept clips",
                                                Some("\\"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, ShearApp::toggle_audition_loop);
                                                }),
                                            ),
                                        )
                                        .child(
                                            control(
                                                "player-bar-prev-stop",
                                                &theme,
                                                Glyph::SkipBack,
                                                false,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                "Previous pin or cut",
                                                Some("Shift ←"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, |a| a.jump_to_adjacent_nav(false));
                                                }),
                                            ),
                                        )
                                        .child(
                                            control(
                                                "player-bar-jump-back",
                                                &theme,
                                                Glyph::Rewind,
                                                false,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                format!("Back {jump_step}"),
                                                Some("←"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, |a| a.jump(false));
                                                }),
                                            ),
                                        )
                                        .child(
                                            div()
                                                .id("player-bar-play")
                                                .debug_selector(|| "player-bar-play".into())
                                                .flex_none()
                                                .mx(px(4.0))
                                                .size(px(PLAY_BUTTON))
                                                .rounded_full()
                                                .bg(theme.solid)
                                                .border_1()
                                                .border_color(theme.solid_border)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .tab_index(0)
                                                .hover(move |s| s.bg(play_hover))
                                                .tooltip(tooltip_over_video(
                                                    if is_paused { "Play" } else { "Pause" },
                                                    Some("Space"),
                                                ))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.act(cx, ShearApp::toggle_play_pause);
                                                }))
                                                .child(icon(
                                                    if is_paused {
                                                        Glyph::PlaySolid
                                                    } else {
                                                        Glyph::PauseSolid
                                                    },
                                                    24.0,
                                                    theme.on_solid,
                                                )),
                                        )
                                        .child(
                                            control(
                                                "player-bar-jump-forward",
                                                &theme,
                                                Glyph::FastForward,
                                                false,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                format!("Forward {jump_step}"),
                                                Some("→"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, |a| a.jump(true));
                                                }),
                                            ),
                                        )
                                        .child(
                                            control(
                                                "player-bar-next-stop",
                                                &theme,
                                                Glyph::SkipForward,
                                                false,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                "Next pin or cut",
                                                Some("Shift →"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, |a| a.jump_to_adjacent_nav(true));
                                                }),
                                            ),
                                        )
                                        .child(
                                            control(
                                                "player-bar-preview-export",
                                                &theme,
                                                Glyph::MonitorPlay,
                                                ctl.previewing,
                                                ctl.can_preview,
                                            )
                                            .tooltip(tooltip_over_video(
                                                if ctl.previewing {
                                                    "Stop export preview"
                                                } else {
                                                    "Preview export from start"
                                                },
                                                Some("P"),
                                            ))
                                            .when(
                                                ctl.can_preview,
                                                |el| {
                                                    el.on_click(cx.listener(|this, _, _, cx| {
                                                        this.act(
                                                            cx,
                                                            ShearApp::toggle_preview_export,
                                                        );
                                                    }))
                                                },
                                            ),
                                        )
                                        .child({
                                            let label = ctl.speed_label;
                                            let speed_sel = format!("player-bar-speed:{label}");
                                            div()
                                                .id("player-bar-speed")
                                                .debug_selector(move || speed_sel.clone())
                                                .flex_none()
                                                .h(px(CONTROL))
                                                .w(px(SPEED_W))
                                                .px(px(10.0))
                                                .rounded(px(8.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(6.0))
                                                .cursor_pointer()
                                                .tab_index(0)
                                                .hover(move |s| s.bg(play_hover))
                                                .when(!ctl.speed_is_default, |el| {
                                                    el.bg(theme.accent_strong.opacity(0.18))
                                                        .text_color(theme.accent_strong)
                                                })
                                                .font_family(theme.font_mono.clone())
                                                .text_size(px(18.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .tooltip(tooltip_over_video(
                                                    "Playback speed",
                                                    Some("< >"),
                                                ))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.act(cx, ShearApp::cycle_playback_speed);
                                                }))
                                                .on_mouse_down(
                                                    MouseButton::Right,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.act(cx, |a| {
                                                            a.reset_playback_speed();
                                                        });
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .on_scroll(cx.listener(
                                                    |this, ev: &ScrollEvent, _, cx| {
                                                        let delta = ev.delta;
                                                        this.act(cx, move |a| {
                                                            a.scroll_playback_speed(delta);
                                                        });
                                                        cx.stop_propagation();
                                                    },
                                                ))
                                                .child(icon(Glyph::Gauge, 18.0, theme.text_muted))
                                                .child(label)
                                        })
                                        .child(
                                            control(
                                                "player-bar-exit",
                                                &theme,
                                                Glyph::ExitFullScreen,
                                                true,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                "Exit full screen",
                                                Some("Esc"),
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.with_app(cx, |a, cx| {
                                                        a.exit_full_screen(cx)
                                                    });
                                                }),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex_basis(px(0.0))
                                        .min_w_0()
                                        .overflow_hidden()
                                        .pl(px(SIDE_GAP))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(SIDE_GAP))
                                        .child(
                                            control(
                                                "player-bar-mute",
                                                &theme,
                                                if ctl.muted {
                                                    Glyph::VolumeOff
                                                } else {
                                                    Glyph::VolumeOn
                                                },
                                                ctl.muted,
                                                true,
                                            )
                                            .tooltip(tooltip_over_video(
                                                if ctl.muted { "Unmute" } else { "Mute" },
                                                None,
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.act(cx, ShearApp::toggle_mute);
                                                }),
                                            ),
                                        )
                                        .when(fit.show_volume_slider, |group| {
                                            group.child({
                                                let fill = ctl.volume_fill;
                                                div()
                                                    .id("player-bar-volume")
                                                    .debug_selector(|| "player-bar-volume".into())
                                                    .flex_none()
                                                    .w(px(VOLUME_W))
                                                    .h(px(CONTROL))
                                                    .relative()
                                                    .flex()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(
                                                            |this, ev: &MouseDownEvent, _, cx| {
                                                                this.volume_dragging = true;
                                                                let frac = fraction_in(
                                                                    this.volume_track.get(),
                                                                    ev.position.x,
                                                                );
                                                                this.act(cx, move |a| {
                                                                    a.begin_volume_drag();
                                                                    a.set_volume_fraction(frac);
                                                                });
                                                                cx.stop_propagation();
                                                            },
                                                        ),
                                                    )
                                                    .on_scroll(cx.listener(
                                                        |this, ev: &ScrollEvent, _, cx| {
                                                            let delta = ev.delta;
                                                            this.act(cx, move |a| {
                                                                if let Some(next) =
                                                                    step_volume_from_scroll(
                                                                        a.volume, a.muted, delta,
                                                                    )
                                                                {
                                                                    a.set_volume_fraction(next);
                                                                }
                                                            });
                                                            cx.stop_propagation();
                                                        },
                                                    ))
                                                    .child(
                                                        canvas(
                                                            move |bounds, _, _| {
                                                                volume_cell.set(bounds)
                                                            },
                                                            |_, _, _, _| {},
                                                        )
                                                        .absolute()
                                                        .inset_0(),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .h(px(6.0))
                                                            .rounded_full()
                                                            .bg(theme.track)
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(gpui::relative(fill))
                                                                    .rounded_full()
                                                                    .bg(theme.accent_strong),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .left(gpui::relative(fill))
                                                            .ml(px(-8.0))
                                                            .size(px(16.0))
                                                            .rounded_full()
                                                            .bg(theme.handle_hover)
                                                            .border_2()
                                                            .border_color(theme.bg),
                                                    )
                                            })
                                        }),
                                ),
                        )
                        // Seek row: the full-width seek bar with the edit's markers.
                        .child(
                            div()
                                .id("player-bar-track")
                                .debug_selector(|| "player-bar-track".into())
                                .w_full()
                                .h(px(SEEK_ROW_H))
                                .relative()
                                .cursor_pointer()
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    if !*hovered {
                                        this.with_app(cx, |a, cx| {
                                            a.set_seek_hover(None);
                                            cx.notify();
                                        });
                                    }
                                }))
                                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                    let x = ev.position.x;
                                    let track = this.track.get();
                                    this.with_app(cx, move |a, cx| {
                                        let sec = seconds_in(track, x, a.duration_sec);
                                        a.set_seek_hover(Some((f32::from(x), sec)));
                                        cx.notify();
                                    });
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        this.scrubbing = true;
                                        let x = ev.position.x;
                                        let track = this.track.get();
                                        this.with_app(cx, move |a, cx| {
                                            let sec = seconds_in(track, x, a.duration_sec);
                                            a.player_bar_begin_scrub(sec);
                                            cx.notify();
                                        });
                                        cx.stop_propagation();
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _, _| track_cell.set(bounds),
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                                .child(render_seek_track_canvas(seek_data)),
                        ),
                )
            })
    }
}
