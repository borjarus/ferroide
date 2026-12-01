//! Rendering of the editor's view layer around GPUI Kit's editor: the
//! breadcrumbs and toolbar row, the glyph margin (breakpoints, ▶ run
//! icons), sticky lines, end-of-line inlay hints and the Parameter Info
//! popup.
//!
//! Overlays are positioned from the editor state's layout (line height,
//! scroll offset, caret bounds) of the previous frame; the state notifies
//! on scroll, which re-renders the panel.

use ferro_services::{BreakpointStatus, RunnableKind, TextPos};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    Anchor, AnyElement, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored,
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Editor, EditorState, RopeExt as _},
        menu::DropdownMenu as _,
        v_flex,
    },
    deferred, div, font, point,
    prelude::FluentBuilder as _,
    px,
};

use super::{EditorEvent, EditorPanel, ExternalChange, model};
use crate::{actions, app_state::AppState};

/// Where the first text row starts below the editor's top edge (GPUI Kit's
/// medium input padding).
pub const TEXT_TOP_INSET: f32 = 8.0;
/// Width of the glyph margin (breakpoint slot + run icon slot).
pub const GLYPH_MARGIN_WIDTH: f32 = 34.0;
/// Deepest nesting of sticky headers shown.
pub const MAX_STICKY_LINES: usize = 3;

impl EditorPanel {
    pub(super) fn render_loaded(
        &mut self,
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.measure(state, window, cx);
        let settings = AppState::editor_settings(&self.path, cx).clone();
        let (line_height, scroll, visible) = {
            let s = state.read(cx);
            (
                s.line_height().map(f32::from).unwrap_or(20.0),
                s.scroll_offset(),
                s.visible_row_range(),
            )
        };
        let scroll_y = f32::from(scroll.y);
        let row_top = move |line: u32| px(TEXT_TOP_INSET + line as f32 * line_height + scroll_y);
        let visible = visible.unwrap_or(0..60);
        let first_visible = model::first_visible_line(-scroll_y, TEXT_TOP_INSET, line_height);

        let file_label: SharedString = self.file_name();
        let editor = Editor::new(state)
            .bordered(false)
            .h_full()
            .aria_label(file_label);

        let mut stack = div()
            .id("editor-stack")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(editor);
        // Stage 10: the execution point's line, under the hints.
        stack = stack.children(self.render_execution_line(&visible, row_top, line_height, cx));
        if settings.inlay_hints && !settings.soft_wrap {
            stack = stack.children(self.render_hints(state, &visible, row_top, scroll, cx));
        }
        if !settings.soft_wrap {
            stack = stack.children(self.render_inline_values(&visible, row_top, scroll, cx));
        }
        stack = stack.children(crate::vcs::annotate::inline_blame(
            &self.path,
            &self.services,
            state,
            self.char_width.zip(self.text_left),
            &self.analysis.line_hints,
            row_top,
            scroll,
            cx,
        )); // Stage 9: inline blame
        if settings.sticky_lines && first_visible > 0 {
            stack = stack.child(self.render_sticky(state, first_visible, line_height, window, cx));
        }

        v_flex()
            .size_full()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_signature(cx);
                    this.close_change_popup(cx);
                }
            }))
            .children(self.render_notice_bars(cx))
            .child(self.render_header(settings.breadcrumbs, settings.soft_wrap, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .children(crate::vcs::annotate::blame_column(
                        &self.path,
                        &self.services,
                        state,
                        &visible,
                        row_top,
                        line_height,
                        cx,
                    )) // Stage 9: Annotate
                    .child(self.render_glyph_margin(&visible, row_top, line_height, cx))
                    .child(stack),
            )
            .when_some(self.render_signature(state, cx), |el, popup| {
                el.child(popup)
            })
    }

    /// Measure the monospace character width and where column 0 starts.
    fn measure(
        &mut self,
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.char_width.is_none() {
            let theme = cx.theme();
            let font_id = window
                .text_system()
                .resolve_font(&font(theme.mono_font_family.clone()));
            self.char_width = window
                .text_system()
                .advance(font_id, theme.mono_font_size, 'm')
                .ok()
                .map(|size| size.width);
        }
        if self.text_left.is_some() {
            return;
        }
        let (Some(char_width), Some((caret, _))) =
            (self.char_width, state.read(cx).cursor_layout())
        else {
            return;
        };
        let s = state.read(cx);
        let column = s.cursor_position().character as f32;
        let left =
            caret.left() - s.input_bounds().left() - char_width * column - s.scroll_offset().x;
        if left > px(0.) && left < px(240.) {
            self.text_left = Some(left);
        }
    }

    /// Bars above the text: a conflicting change on disk (with Reload /
    /// Compare / Keep Mine), large-file mode, decoding problems, mixed line
    /// separators.
    fn render_notice_bars(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (warning, muted, border, bg) = (
            theme.warning,
            theme.muted_foreground,
            theme.border,
            theme.secondary,
        );
        let file = self.file_name();
        let bar = |id: &'static str, icon: FerroIcon, color, text: SharedString| {
            h_flex()
                .id(id)
                .gap_2()
                .px_2()
                .py_1()
                .text_xs()
                .bg(bg)
                .border_b_1()
                .border_color(border)
                .child(Icon::from(icon).small().text_color(color))
                .child(div().flex_1().min_w_0().child(text))
        };
        let mut bars = Vec::new();
        match &self.external {
            Some(ExternalChange::Modified(_)) => bars.push(
                bar(
                    "editor-disk-changed",
                    FerroIcon::Warning,
                    warning,
                    tr_args(
                        "editor-changed-on-disk-dirty",
                        &[("file", file.to_string().into())],
                    ),
                )
                .child(
                    Button::new("editor-reload")
                        .xsmall()
                        .label(tr("editor-reload"))
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .child(
                    Button::new("editor-compare")
                        .xsmall()
                        .label(tr("editor-compare"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::CompareWithDisk))),
                )
                .child(
                    Button::new("editor-keep-mine")
                        .xsmall()
                        .ghost()
                        .label(tr("editor-keep-mine"))
                        .on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))),
                )
                .into_any_element(),
            ),
            Some(ExternalChange::Deleted) => bars.push(
                bar(
                    "editor-disk-deleted",
                    FerroIcon::Warning,
                    warning,
                    tr_args(
                        "editor-deleted-on-disk",
                        &[("file", file.to_string().into())],
                    ),
                )
                .child(
                    Button::new("editor-keep-mine")
                        .xsmall()
                        .ghost()
                        .label(tr("editor-keep-mine"))
                        .on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))),
                )
                .into_any_element(),
            ),
            None => {}
        }
        let disk = &self.disk;
        if disk.truncated {
            let mb = (ferro_text::file::PREVIEW_BYTES / (1024 * 1024)) as u64;
            bars.push(
                bar(
                    "editor-huge",
                    FerroIcon::Info,
                    muted,
                    tr_args("editor-huge-file", &[("mb", mb.into())]),
                )
                .into_any_element(),
            );
        } else if disk.is_large() {
            bars.push(
                bar(
                    "editor-large",
                    FerroIcon::Info,
                    muted,
                    tr("editor-large-file"),
                )
                .into_any_element(),
            );
        }
        if disk.decode_errors {
            bars.push(
                bar(
                    "editor-decode-errors",
                    FerroIcon::Warning,
                    warning,
                    tr_args(
                        "editor-decode-errors",
                        &[("encoding", disk.format.encoding.label().into())],
                    ),
                )
                .into_any_element(),
            );
        }
        if disk.mixed_line_endings {
            bars.push(
                bar(
                    "editor-mixed-endings",
                    FerroIcon::Info,
                    muted,
                    tr_args(
                        "editor-mixed-line-endings",
                        &[("ending", disk.format.line_ending.label().into())],
                    ),
                )
                .into_any_element(),
            );
        }
        bars
    }

    fn render_header(
        &self,
        breadcrumbs: bool,
        soft_wrap: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let inlay = AppState::editor_settings(&self.path, cx).inlay_hints;
        let mut crumbs = h_flex()
            .id("editor-breadcrumbs")
            .flex_1()
            .min_w_0()
            .gap_1()
            .overflow_hidden()
            .text_xs()
            .text_color(muted);
        if breadcrumbs {
            let relative = self
                .services
                .project
                .roots()
                .iter()
                .find_map(|root| self.path.strip_prefix(root).ok().map(|p| p.to_path_buf()))
                .unwrap_or_else(|| self.path.clone());
            let segments: Vec<String> = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            for (ix, segment) in segments.into_iter().enumerate() {
                if ix > 0 {
                    crumbs = crumbs.child("›");
                }
                crumbs = crumbs.child(div().whitespace_nowrap().child(segment));
            }
            for (ix, symbol) in self.breadcrumb_symbols(cx).into_iter().enumerate() {
                let target = symbol.selection;
                crumbs = crumbs.child("›").child(
                    Button::new(("editor-crumb", ix))
                        .ghost()
                        .xsmall()
                        .label(symbol.name.clone())
                        .tooltip(tr("editor-breadcrumb-tooltip"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.go_to(target, window, cx);
                        })),
                );
            }
        }
        let (errors, warnings) = self.problem_counts();
        let toolbar = h_flex()
            .gap_1()
            .flex_none()
            .when(errors + warnings > 0, |el| {
                el.child(
                    Button::new("editor-problems")
                        .ghost()
                        .xsmall()
                        .label(tr_args(
                            "editor-problem-count",
                            &[("errors", errors.into()), ("warnings", warnings.into())],
                        ))
                        .tooltip(tr("action-next-problem"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let services = this.services.clone();
                            this.run_command(
                                super::EditorCommand::NextProblem,
                                &services,
                                window,
                                cx,
                            )
                        })),
                )
            })
            .child(
                Button::new("editor-search")
                    .ghost()
                    .xsmall()
                    .icon(Icon::from(FerroIcon::Search))
                    .tooltip(tr("editor-toolbar-search"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(state) = this.state().cloned() {
                            state.update(cx, |state, cx| {
                                state.focus(window, cx);
                                state.open_search(false, cx);
                            });
                        }
                    })),
            )
            .child(
                Button::new("editor-soft-wrap")
                    .ghost()
                    .xsmall()
                    .label(tr("editor-toolbar-soft-wrap"))
                    .selected(soft_wrap)
                    .tooltip(tr("editor-toolbar-soft-wrap"))
                    .on_click(|_, _, cx| {
                        AppState::update_settings(cx, |s| s.editor.soft_wrap = !s.editor.soft_wrap)
                    }),
            )
            .child(
                Button::new("editor-inlay-hints")
                    .ghost()
                    .xsmall()
                    .label(tr("editor-toolbar-inlay-hints"))
                    .selected(inlay)
                    .tooltip(tr("editor-toolbar-inlay-hints"))
                    .on_click(|_, _, cx| {
                        AppState::update_settings(cx, |s| {
                            s.editor.inlay_hints = !s.editor.inlay_hints
                        })
                    }),
            )
            // Stage 12: the Markdown preview and HTTP requests.
            .when(crate::tools::markdown::is_markdown(&self.path), |el| {
                el.child(
                    Button::new("editor-markdown-preview")
                        .ghost()
                        .xsmall()
                        .icon(Icon::from(FerroIcon::Preview))
                        .tooltip(tr("action-toggle-markdown-preview"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(actions::ToggleMarkdownPreview), cx)
                        }),
                )
            })
            .when(crate::tools::http::is_http_file(&self.path), |el| {
                el.child(
                    Button::new("editor-http-environment")
                        .ghost()
                        .xsmall()
                        .icon(Icon::from(FerroIcon::Http))
                        .tooltip(tr("action-select-http-environment"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(actions::SelectHttpEnvironment), cx)
                        }),
                )
            })
            .child(
                Button::new("editor-show-diff")
                    .ghost()
                    .xsmall()
                    .icon(Icon::from(FerroIcon::Diff))
                    .tooltip(tr("action-show-diff"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(actions::ShowDiff), cx)
                    }),
            );
        h_flex()
            .id("editor-header")
            .h(px(28.))
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .child(crumbs)
            .child(toolbar)
    }

    fn render_glyph_margin(
        &self,
        visible: &std::ops::Range<usize>,
        row_top: impl Fn(u32) -> Pixels,
        line_height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bookmarks = crate::search::bookmarked_lines(
            &crate::workspace::project_key(&self.services),
            &self.path,
            cx,
        );
        let theme = cx.theme();
        let (danger, success, hover, info, warning, muted) = (
            theme.danger,
            theme.success,
            theme.list_hover,
            theme.info,
            theme.warning,
            theme.muted_foreground,
        );
        let breakpoints_muted = self.services.debug.breakpoints_muted();
        let execution = self.debug.execution;
        let mut margin = div()
            .id("editor-glyph-margin")
            .relative()
            .w(px(GLYPH_MARGIN_WIDTH))
            .h_full()
            .flex_none()
            .overflow_hidden()
            .bg(theme.background);
        for line in visible.start as u32..visible.end as u32 {
            let breakpoint = self.breakpoints.iter().find(|b| b.line == line).cloned();
            let runnable = self.analysis.runnables.iter().find(|r| r.line == line);
            let bookmarked = bookmarks.contains(&line);
            let mut row = h_flex()
                .id(("glyph-row", line as usize))
                .absolute()
                .top(row_top(line))
                .left_0()
                .w_full()
                .h(px(line_height))
                .cursor_pointer()
                .hover(|el| el.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_breakpoint(line, cx)))
                // Right click: the breakpoint's properties (adds one).
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        crate::dialogs::breakpoint::show(
                            this.services.clone(),
                            this.path.clone(),
                            line,
                            window,
                            cx,
                        );
                    }),
                )
                // A bookmark: a bar along the margin's left edge.
                .when(bookmarked, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(2.))
                            .w(px(3.))
                            .h(px((line_height - 4.).max(2.)))
                            .rounded_sm()
                            .bg(info),
                    )
                })
                .child(
                    div()
                        .w(px(16.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .relative()
                        .when_some(breakpoint, |el, bp| {
                            // Logpoints are squares, conditional breakpoints
                            // get a ring; disabled ones are hollow, unbound
                            // and muted ones grey.
                            let color = if breakpoints_muted
                                || matches!(bp.status, BreakpointStatus::Unverified(_))
                            {
                                muted
                            } else if bp.is_logpoint() {
                                warning
                            } else {
                                danger
                            };
                            let tooltip = breakpoint_tooltip(&bp);
                            el.child(
                                div()
                                    .id(("glyph-breakpoint", line as usize))
                                    .size(px(10.))
                                    .when(!bp.is_logpoint(), |el| el.rounded_full())
                                    .when(bp.is_logpoint(), |el| el.rounded_sm())
                                    .when(bp.enabled, |el| el.bg(color))
                                    .when(!bp.enabled || bp.is_conditional(), |el| {
                                        el.border_2().border_color(if bp.enabled {
                                            warning
                                        } else {
                                            color
                                        })
                                    })
                                    .when_some(tooltip, |el, tip| {
                                        el.tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                                .build(window, cx)
                                        })
                                    }),
                            )
                        })
                        .when_some(execution.filter(|e| e.line == line), |el, point| {
                            el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::from(FerroIcon::Forward)
                                            .small()
                                            .text_color(if point.top { warning } else { muted }),
                                    ),
                            )
                        }),
                );
            if let Some(runnable) = runnable
                && crate::tools::http::is_http_file(&self.path)
            {
                // Stage 12: an HTTP request is sent with one click.
                let path = self.path.clone();
                row = row.child(
                    Button::new(("glyph-run", line as usize))
                        .ghost()
                        .xsmall()
                        .icon(Icon::from(FerroIcon::Run).text_color(success))
                        .tooltip(tr_args(
                            "tools-http-send-tooltip",
                            &[("request", runnable.label.clone().into())],
                        ))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            window.dispatch_action(
                                Box::new(crate::requests::SendHttpRequestAt {
                                    path: path.clone(),
                                    line,
                                }),
                                cx,
                            );
                        }),
                );
            } else if let Some(runnable) = runnable {
                let tooltip = match runnable.kind {
                    RunnableKind::Main => tr_args("editor-run-main", &[]),
                    RunnableKind::Test | RunnableKind::TestModule => tr_args(
                        "editor-run-test",
                        &[("name", runnable.label.clone().into())],
                    ),
                };
                row = row.child(
                    Button::new(("glyph-run", line as usize))
                        .ghost()
                        .xsmall()
                        .icon(Icon::from(FerroIcon::Run).text_color(success))
                        .tooltip(tooltip)
                        .dropdown_menu({
                            let (path, runnable) = (self.path.clone(), runnable.clone());
                            move |menu, _, _| {
                                let request = |debug| {
                                    Box::new(crate::requests::RunRunnable {
                                        path: path.clone(),
                                        runnable: runnable.clone(),
                                        debug,
                                    })
                                };
                                menu.menu(tr("action-run"), request(false))
                                    .menu(tr("action-debug"), request(true))
                            }
                        }),
                );
            }
            margin = margin.child(row);
        }
        margin.children(self.render_change_markers(
            visible,
            &row_top,
            line_height,
            GLYPH_MARGIN_WIDTH,
            cx,
        ))
    }

    /// The line of the execution point, tinted across the editor.
    fn render_execution_line(
        &self,
        visible: &std::ops::Range<usize>,
        row_top: impl Fn(u32) -> Pixels,
        line_height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let point = self.debug.execution?;
        if !visible.contains(&(point.line as usize)) {
            return None;
        }
        let theme = cx.theme();
        let color = if point.top {
            theme.warning
        } else {
            theme.muted_foreground
        };
        Some(
            div()
                .id("editor-execution-line")
                .absolute()
                .top(row_top(point.line))
                .left_0()
                .w_full()
                .h(px(line_height))
                .bg(color.opacity(0.18))
                .into_any_element(),
        )
    }

    /// Variable values at the end of lines while paused (Stage 10).
    fn render_inline_values(
        &self,
        visible: &std::ops::Range<usize>,
        row_top: impl Fn(u32) -> Pixels,
        scroll: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(char_width), Some(text_left)) = (self.char_width, self.text_left) else {
            return Vec::new();
        };
        let theme = cx.theme();
        let (color, font_family, font_size) = (
            theme.info.opacity(0.9),
            theme.mono_font_family.clone(),
            theme.mono_font_size,
        );
        let inlay = AppState::editor_settings(&self.path, cx).inlay_hints;
        self.debug
            .inline_values
            .iter()
            .filter(|h| visible.contains(&(h.line as usize)))
            .map(|value| {
                // After the line's inlay hints, when they are shown.
                let hint_chars = inlay
                    .then(|| {
                        self.analysis
                            .line_hints
                            .iter()
                            .find(|h| h.line == value.line)
                            .map(|h| h.label.chars().count() + 3)
                    })
                    .flatten()
                    .unwrap_or(0);
                let left = text_left
                    + char_width * ((value.line_len as usize + hint_chars) as f32 + 3.0)
                    + scroll.x;
                div()
                    .absolute()
                    .top(row_top(value.line))
                    .left(left)
                    .text_color(color)
                    .font_family(font_family.clone())
                    .text_size(font_size)
                    .italic()
                    .whitespace_nowrap()
                    .child(value.label.clone())
                    .into_any_element()
            })
            .collect()
    }

    fn render_hints(
        &self,
        state: &Entity<EditorState>,
        visible: &std::ops::Range<usize>,
        row_top: impl Fn(u32) -> Pixels,
        scroll: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(char_width), Some(text_left)) = (self.char_width, self.text_left) else {
            return Vec::new();
        };
        let _ = state;
        let theme = cx.theme();
        let (muted, bg) = (theme.muted_foreground, theme.secondary);
        let font_family = theme.mono_font_family.clone();
        let font_size = theme.mono_font_size;
        let first = self
            .analysis
            .line_hints
            .partition_point(|h| (h.line as usize) < visible.start);
        self.analysis.line_hints[first..]
            .iter()
            .take_while(|h| (h.line as usize) < visible.end)
            .cloned()
            .map(|hint| {
                let left = text_left + char_width * (hint.line_len as f32 + 2.0) + scroll.x;
                div()
                    .absolute()
                    .top(row_top(hint.line))
                    .left(left)
                    .px_1()
                    .rounded_sm()
                    .bg(bg)
                    .text_color(muted)
                    .font_family(font_family.clone())
                    .text_size(font_size)
                    .whitespace_nowrap()
                    .child(hint.label)
                    .into_any_element()
            })
            .collect()
    }

    fn render_sticky(
        &self,
        state: &Entity<EditorState>,
        first_visible: u32,
        line_height: f32,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lines = model::sticky_lines(&self.analysis.symbols, first_visible, MAX_STICKY_LINES);
        let rope = state.read(cx).text().clone();
        let theme = cx.theme();
        let (bg, border, hover, fg) = (
            theme.background,
            theme.border,
            theme.list_hover,
            theme.foreground,
        );
        let font_family = theme.mono_font_family.clone();
        let font_size = theme.mono_font_size;
        let left = self.text_left.unwrap_or(px(48.));
        v_flex()
            .id("editor-sticky-lines")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bg(bg)
            .when(!lines.is_empty(), |el| el.border_b_1().border_color(border))
            .children(lines.into_iter().map(|line| {
                let start =
                    rope.position_to_offset(&gpui_kit::component::input::Position::new(line, 0));
                let end = rope
                    .position_to_offset(&gpui_kit::component::input::Position::new(line + 1, 0));
                let text = rope
                    .slice(start..end.max(start))
                    .to_string()
                    .trim_end()
                    .to_string();
                div()
                    .id(("sticky-line", line as usize))
                    .h(px(line_height))
                    .pl(left)
                    .font_family(font_family.clone())
                    .text_size(font_size)
                    .text_color(fg)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|el| el.bg(hover))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to(TextPos::new(line, 0), window, cx)
                    }))
            }))
    }

    fn render_signature(
        &self,
        state: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let help = self.signature.as_ref()?;
        let (caret, _) = state.read(cx).cursor_layout()?;
        let theme = cx.theme();
        let label = &help.label;
        let active = help
            .parameters
            .get(help.active_parameter)
            .filter(|r| {
                r.end <= label.len()
                    && label.is_char_boundary(r.start)
                    && label.is_char_boundary(r.end)
            })
            .cloned()
            .unwrap_or(0..0);
        let popup = v_flex()
            .id("editor-parameter-info")
            .max_w(px(520.))
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_md()
            .font_family(theme.mono_font_family.clone())
            .text_size(theme.mono_font_size)
            .child(
                h_flex()
                    .child(label[..active.start].to_string())
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme.primary)
                            .child(label[active.clone()].to_string()),
                    )
                    .child(label[active.end..].to_string()),
            )
            .when_some(help.documentation.clone(), |el, doc| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(doc),
                )
            });
        Some(
            deferred(
                anchored()
                    .position(point(caret.left(), caret.top()))
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window()
                    .child(popup),
            )
            .into_any_element(),
        )
    }
}

/// What a breakpoint's glyph explains on hover: its condition, hit count,
/// log message, or why the debugger could not bind it.
fn breakpoint_tooltip(bp: &ferro_services::Breakpoint) -> Option<SharedString> {
    let mut lines: Vec<String> = Vec::new();
    if let Some(c) = &bp.condition {
        lines.push(
            tr_args(
                "editor-breakpoint-condition",
                &[("condition", c.clone().into())],
            )
            .to_string(),
        );
    }
    if let Some(h) = &bp.hit_condition {
        lines.push(tr_args("editor-breakpoint-hit", &[("count", h.clone().into())]).to_string());
    }
    if let Some(m) = &bp.log_message {
        lines.push(tr_args("editor-breakpoint-log", &[("message", m.clone().into())]).to_string());
    }
    if let BreakpointStatus::Unverified(reason) = &bp.status {
        lines.push(
            tr_args(
                "editor-breakpoint-unverified",
                &[("reason", reason.clone().unwrap_or_default().into())],
            )
            .to_string(),
        );
    }
    (!lines.is_empty()).then(|| lines.join("\n").into())
}
