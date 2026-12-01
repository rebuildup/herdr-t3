//! The `App` the story runner drives: renders one manifest case per
//! `Context`/`Offscreen` pair (issue #913).

use cpui::{App, Ui};

use crate::manifest::Node;
use crate::mount::{render_case, MountCx};
use crate::tokens::tokens;

pub struct StoryApp {
    pub root: Option<Node>,
    pub cx: MountCx,
}

impl StoryApp {
    pub fn new(
        root: Option<Node>,
        dark: bool,
        drop: Option<crate::manifest::RoleExpect>,
        content_width: f32,
    ) -> Self {
        let t = tokens(dark);
        let mut cx = MountCx::new(t, dark);
        cx.drop = drop;
        cx.content_width = content_width;
        StoryApp { root, cx }
    }
}

impl App for StoryApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        render_case(ui, self.root.as_ref(), &mut self.cx);
    }
}

/// cpui `Theme` derived from the same T3 tokens so framework widgets
/// (focus ring, default text metrics) stay consistent with the
/// component palette.
pub fn cpui_theme(dark: bool) -> cpui::Theme {
    let base = if dark {
        cpui::Theme::dark()
    } else {
        cpui::Theme::light()
    };
    let tok = tokens(dark);
    cpui::Theme {
        background: tok.background,
        foreground: tok.foreground,
        surface: tok.card,
        muted: tok.muted,
        muted_foreground: tok.muted_foreground,
        border: tok.border,
        border_strong: tok.input,
        accent: tok.primary,
        accent_hover: tok.primary.alpha(0.9),
        accent_active: tok.primary,
        accent_foreground: tok.primary_foreground,
        secondary: tok.secondary,
        secondary_foreground: tok.secondary_foreground,
        danger: tok.destructive,
        danger_hover: tok.destructive.alpha(0.9),
        danger_active: tok.destructive,
        danger_foreground: tok.primary_foreground,
        success: tok.success,
        success_foreground: tok.success_foreground,
        warning: tok.warning,
        warning_foreground: tok.warning_foreground,
        ring: tok.primary,
        ..base
    }
}
