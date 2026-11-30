//! Lucide icon set for GPUI chrome (issue #861) — the `icon` field the
//! TS `PaletteAction`s carry as React nodes. Each variant maps to a
//! bundled `assets/icons/<name>.svg` generated from the pinned
//! `lucide-react` package (ISC license, see THIRD_PARTY_NOTICES).
//!
//! Rendering goes through the shared [`crate::agent_identity::AgentIconAssets`]
//! `AssetSource` (`icons/` prefix branch), so test hosts that skip the
//! asset source still lay out — `svg()` misses quietly like the agent
//! glyphs do.

use gpui::{px, AnyElement, IntoElement, SharedString, Styled};
use ui_kit::tokens::Palette;

/// One lucide glyph. Names match the `lucide-react` export used by the
/// TS source (`MonitorIcon` → [`UiIcon::Monitor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiIcon {
    Monitor,
    Columns2,
    SquarePen,
    PanelLeft,
    PanelRight,
    Settings,
    SquareTerminal,
    SquarePlus,
    Maximize2,
    SquareSplitHorizontal,
    Rows2,
    SquareKanban,
    X,
    Pencil,
    Info,
    MessageSquare,
    Copy,
    FolderGit2,
    FolderKanban,
    SquarePlay,
    GitBranch,
    MessagesSquare,
    Gauge,
    Package,
    ArrowLeftRight,
    Bot,
    Sparkles,
    KeyRound,
    Server,
    Plug,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Moon,
    Sun,
    Search,
    CalendarClock,
    History,
    RotateCcw,
    Settings2,
    Palette,
    Wrench,
    Terminal,
    Check,
    MousePointerClick,
    Minimize2,
    Wifi,
    Unplug,
    CheckCheck,
    MessageSquareText,
    Focus,
    Puzzle,
}

impl UiIcon {
    /// Asset path inside `AgentIconAssets` (`icons/<kebab>.svg`).
    pub fn asset_path(self) -> &'static str {
        match self {
            UiIcon::Monitor => "icons/monitor.svg",
            UiIcon::Columns2 => "icons/columns-2.svg",
            UiIcon::SquarePen => "icons/square-pen.svg",
            UiIcon::PanelLeft => "icons/panel-left.svg",
            UiIcon::PanelRight => "icons/panel-right.svg",
            UiIcon::Settings => "icons/settings.svg",
            UiIcon::SquareTerminal => "icons/square-terminal.svg",
            UiIcon::SquarePlus => "icons/square-plus.svg",
            UiIcon::Maximize2 => "icons/maximize-2.svg",
            UiIcon::SquareSplitHorizontal => "icons/square-split-horizontal.svg",
            UiIcon::Rows2 => "icons/rows-2.svg",
            UiIcon::SquareKanban => "icons/square-kanban.svg",
            UiIcon::X => "icons/x.svg",
            UiIcon::Pencil => "icons/pencil.svg",
            UiIcon::Info => "icons/info.svg",
            UiIcon::MessageSquare => "icons/message-square.svg",
            UiIcon::Copy => "icons/copy.svg",
            UiIcon::FolderGit2 => "icons/folder-git-2.svg",
            UiIcon::FolderKanban => "icons/folder-kanban.svg",
            UiIcon::SquarePlay => "icons/square-play.svg",
            UiIcon::GitBranch => "icons/git-branch.svg",
            UiIcon::MessagesSquare => "icons/messages-square.svg",
            UiIcon::Gauge => "icons/gauge.svg",
            UiIcon::Package => "icons/package.svg",
            UiIcon::ArrowLeftRight => "icons/arrow-left-right.svg",
            UiIcon::Bot => "icons/bot.svg",
            UiIcon::Sparkles => "icons/sparkles.svg",
            UiIcon::KeyRound => "icons/key-round.svg",
            UiIcon::Server => "icons/server.svg",
            UiIcon::Plug => "icons/plug.svg",
            UiIcon::ChevronLeft => "icons/chevron-left.svg",
            UiIcon::ChevronRight => "icons/chevron-right.svg",
            UiIcon::ChevronUp => "icons/chevron-up.svg",
            UiIcon::ChevronDown => "icons/chevron-down.svg",
            UiIcon::ArrowLeft => "icons/arrow-left.svg",
            UiIcon::ArrowRight => "icons/arrow-right.svg",
            UiIcon::ArrowUp => "icons/arrow-up.svg",
            UiIcon::ArrowDown => "icons/arrow-down.svg",
            UiIcon::Moon => "icons/moon.svg",
            UiIcon::Sun => "icons/sun.svg",
            UiIcon::Search => "icons/search.svg",
            UiIcon::CalendarClock => "icons/calendar-clock.svg",
            UiIcon::History => "icons/history.svg",
            UiIcon::RotateCcw => "icons/rotate-ccw.svg",
            UiIcon::Settings2 => "icons/settings-2.svg",
            UiIcon::Palette => "icons/palette.svg",
            UiIcon::Wrench => "icons/wrench.svg",
            UiIcon::Terminal => "icons/terminal.svg",
            UiIcon::Check => "icons/check.svg",
            UiIcon::MousePointerClick => "icons/mouse-pointer-click.svg",
            UiIcon::Minimize2 => "icons/minimize-2.svg",
            UiIcon::Wifi => "icons/wifi.svg",
            UiIcon::Unplug => "icons/unplug.svg",
            UiIcon::CheckCheck => "icons/check-check.svg",
            UiIcon::MessageSquareText => "icons/message-square-text.svg",
            UiIcon::Focus => "icons/focus.svg",
            UiIcon::Puzzle => "icons/puzzle.svg",
        }
    }

    /// `size-4` lucide glyph tinted `icon_muted` — the CommandItem icon
    /// color upstream (`text-icon-muted` on the search addon, inherited
    /// muted tone on rows).
    pub fn render(self, p: &Palette, size: f32) -> AnyElement {
        svg_icon(self, p.icon_muted, size)
    }
}

/// Bare `svg()` element for an icon at `size` px, tinted `color`.
pub fn svg_icon(icon: UiIcon, color: gpui::Hsla, size: f32) -> AnyElement {
    gpui::svg()
        .path(SharedString::from(icon.asset_path()))
        .size(px(size))
        .text_color(color)
        .into_any_element()
}

/// `AssetSource::load` branch for `icons/*.svg` — the literal
/// `include_bytes!` table keeps the bundle static.
pub(crate) fn ui_icon_svg(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix("icons/")?.strip_suffix(".svg")?;
    Some(match name {
        "monitor" => include_bytes!("../assets/icons/monitor.svg"),
        "columns-2" => include_bytes!("../assets/icons/columns-2.svg"),
        "square-pen" => include_bytes!("../assets/icons/square-pen.svg"),
        "panel-left" => include_bytes!("../assets/icons/panel-left.svg"),
        "panel-right" => include_bytes!("../assets/icons/panel-right.svg"),
        "settings" => include_bytes!("../assets/icons/settings.svg"),
        "square-terminal" => include_bytes!("../assets/icons/square-terminal.svg"),
        "square-plus" => include_bytes!("../assets/icons/square-plus.svg"),
        "maximize-2" => include_bytes!("../assets/icons/maximize-2.svg"),
        "square-split-horizontal" => {
            include_bytes!("../assets/icons/square-split-horizontal.svg")
        }
        "rows-2" => include_bytes!("../assets/icons/rows-2.svg"),
        "square-kanban" => include_bytes!("../assets/icons/square-kanban.svg"),
        "x" => include_bytes!("../assets/icons/x.svg"),
        "pencil" => include_bytes!("../assets/icons/pencil.svg"),
        "info" => include_bytes!("../assets/icons/info.svg"),
        "message-square" => include_bytes!("../assets/icons/message-square.svg"),
        "copy" => include_bytes!("../assets/icons/copy.svg"),
        "folder-git-2" => include_bytes!("../assets/icons/folder-git-2.svg"),
        "folder-kanban" => include_bytes!("../assets/icons/folder-kanban.svg"),
        "square-play" => include_bytes!("../assets/icons/square-play.svg"),
        "git-branch" => include_bytes!("../assets/icons/git-branch.svg"),
        "messages-square" => include_bytes!("../assets/icons/messages-square.svg"),
        "gauge" => include_bytes!("../assets/icons/gauge.svg"),
        "package" => include_bytes!("../assets/icons/package.svg"),
        "arrow-left-right" => include_bytes!("../assets/icons/arrow-left-right.svg"),
        "bot" => include_bytes!("../assets/icons/bot.svg"),
        "sparkles" => include_bytes!("../assets/icons/sparkles.svg"),
        "key-round" => include_bytes!("../assets/icons/key-round.svg"),
        "server" => include_bytes!("../assets/icons/server.svg"),
        "plug" => include_bytes!("../assets/icons/plug.svg"),
        "chevron-left" => include_bytes!("../assets/icons/chevron-left.svg"),
        "chevron-right" => include_bytes!("../assets/icons/chevron-right.svg"),
        "chevron-up" => include_bytes!("../assets/icons/chevron-up.svg"),
        "chevron-down" => include_bytes!("../assets/icons/chevron-down.svg"),
        "arrow-left" => include_bytes!("../assets/icons/arrow-left.svg"),
        "arrow-right" => include_bytes!("../assets/icons/arrow-right.svg"),
        "arrow-up" => include_bytes!("../assets/icons/arrow-up.svg"),
        "arrow-down" => include_bytes!("../assets/icons/arrow-down.svg"),
        "moon" => include_bytes!("../assets/icons/moon.svg"),
        "sun" => include_bytes!("../assets/icons/sun.svg"),
        "search" => include_bytes!("../assets/icons/search.svg"),
        "calendar-clock" => include_bytes!("../assets/icons/calendar-clock.svg"),
        "history" => include_bytes!("../assets/icons/history.svg"),
        "rotate-ccw" => include_bytes!("../assets/icons/rotate-ccw.svg"),
        "settings-2" => include_bytes!("../assets/icons/settings-2.svg"),
        "palette" => include_bytes!("../assets/icons/palette.svg"),
        "wrench" => include_bytes!("../assets/icons/wrench.svg"),
        "terminal" => include_bytes!("../assets/icons/terminal.svg"),
        "check" => include_bytes!("../assets/icons/check.svg"),
        "mouse-pointer-click" => {
            include_bytes!("../assets/icons/mouse-pointer-click.svg")
        }
        "minimize-2" => include_bytes!("../assets/icons/minimize-2.svg"),
        "wifi" => include_bytes!("../assets/icons/wifi.svg"),
        "unplug" => include_bytes!("../assets/icons/unplug.svg"),
        "check-check" => include_bytes!("../assets/icons/check-check.svg"),
        "message-square-text" => {
            include_bytes!("../assets/icons/message-square-text.svg")
        }
        "focus" => include_bytes!("../assets/icons/focus.svg"),
        "puzzle" => include_bytes!("../assets/icons/puzzle.svg"),
        _ => return None,
    })
}

/// Palette row id → lucide glyph, mirroring the `icon:` JSX each
/// `PaletteAction` carries in `CommandMenu.tsx`. `None` for ids with
/// no upstream counterpart (defensive — every emitted id maps).
pub fn for_palette_action(id: &str) -> Option<UiIcon> {
    use UiIcon::*;
    Some(match id {
        "new-workspace" => SquarePen,
        "toggle-sidebar" => PanelLeft,
        "settings" => Settings,
        "goto" => SquareTerminal,
        "toggle-plugins-panel" => PanelRight,
        "panel-plugins" => Plug,
        "new-tab" => SquarePlus,
        "split-right" => Columns2,
        "toggle-zoom" => Maximize2,
        "split-down" => Rows2,
        "close-pane" | "close-tab" => X,
        "rename-tab" | "rename-pane" => Pencil,
        "pane-details" => Info,
        "pane-message" => MessageSquare,
        "pane-copy" => Copy,
        "panel-git" => FolderGit2,
        "panel-projects" => FolderKanban,
        "panel-scripts" => SquarePlay,
        "panel-worktrees" => GitBranch,
        "panel-conversations" => MessagesSquare,
        "panel-usage" => Gauge,
        "panel-artifacts" => Package,
        "panel-handoffs" => ArrowLeftRight,
        "panel-controls" => Bot,
        "panel-textgen" => Sparkles,
        "panel-secrets" => KeyRound,
        "panel-machines" => Server,
        "panel-mcp" => Plug,
        "panel-checkpoints" => History,
        "panel-automations" => CalendarClock,
        "tab-move-left" => ChevronLeft,
        "tab-move-right" => ChevronRight,
        "workspace-move--1" => ChevronUp,
        "workspace-move-1" => ChevronDown,
        "theme-dark" => Moon,
        "theme-light" | "theme-system" => Sun,
        _ if id.starts_with("pane-swap-") => SquareSplitHorizontal,
        _ if id == "pane-focus-left" => ArrowLeft,
        _ if id == "pane-focus-right" => ArrowRight,
        _ if id == "pane-focus-up" => ArrowUp,
        _ if id == "pane-focus-down" => ArrowDown,
        _ if id.starts_with("ws-") || id.starts_with("mc-") => Monitor,
        _ => return None,
    })
}
