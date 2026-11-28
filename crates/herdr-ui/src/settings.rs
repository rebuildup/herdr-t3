//! Renderer settings model (issue #657) — port of `src/lib/settings.ts`
//! (`settings-persistence@1`, contract `docs/migration/contracts/
//! settings-persistence.md`).
//!
//! Three typed sections, one storage key each — the same keys the TS
//! store owns so a future B7 persistence layer can round-trip the same
//! JSON shapes:
//!
//! - `herdr-t3:settings:terminal` — fontFamily, fontSize, lineHeight,
//!   scrollbackLines, copyOnSelect, copyStartPattern, copyEndPattern.
//! - `herdr-t3:settings:general` — confirmCloseWorkspace.
//! - `herdr-t3:settings:notifications` — position.
//!
//! Parse semantics mirror the TS `parse*Settings` functions exactly:
//! missing/corrupt fields fall back per-field to defaults, numbers are
//! clamped to the TS ranges, `copyOnSelect` is a strict `=== true`
//! boolean, strings are length-bounded, and `lineHeight: null` means
//! "measure the font's own line height".
//!
//! Persistence boundary: B7 owns the Rust-side schema and storage
//! (`settings-persistence@1` — "Rust side owns schema"). Until that
//! lands, [`AppSettings`] lives in memory on the view — the same
//! in-memory posture `palette::AppearanceMode` already documents for
//! the appearance override. Nothing here writes to disk.

use serde_json::{Map, Value};

/* ------------------------------ storage keys --------------------------- */

pub const TERMINAL_KEY: &str = "herdr-t3:settings:terminal";
pub const GENERAL_KEY: &str = "herdr-t3:settings:general";
pub const NOTIFICATIONS_KEY: &str = "herdr-t3:settings:notifications";

/* ------------------------------- terminal ------------------------------ */

/// `TerminalSettings` — see `src/lib/settings.ts`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalSettings {
    /// CSS font-family list; "" resolves the app monospace stack.
    pub font_family: String,
    pub font_size: f64,
    /// Cell height as a multiple of font_size; `None` measures the
    /// font's own line height (TS `null`).
    pub line_height: Option<f64>,
    pub scrollback_lines: u64,
    /// Copy a completed local selection to the OS clipboard
    /// (issue #440); applies to open panes live.
    pub copy_on_select: bool,
    /// User-defined start/end regexes for the copy-report dialog's
    /// custom range candidate (issue #429). Empty disables that side;
    /// an invalid pattern degrades to "no custom range" at match time.
    pub copy_start_pattern: String,
    pub copy_end_pattern: String,
}

pub const TERMINAL_DEFAULTS: TerminalSettings = TerminalSettings {
    font_family: String::new(),
    font_size: 13.0,
    line_height: None,
    scrollback_lines: 10_000,
    copy_on_select: false,
    copy_start_pattern: String::new(),
    copy_end_pattern: String::new(),
};

/// TS `num(value, fallback, min, max)` — finite numbers only, clamped.
fn num(value: Option<&Value>, fallback: f64, min: f64, max: f64) -> f64 {
    match value.and_then(Value::as_f64) {
        Some(v) if v.is_finite() => v.clamp(min, max),
        _ => fallback,
    }
}

/// `parseTerminalSettings` — field-by-field fallback, never a whole-
/// object rejection (corrupt JSON object → all defaults, matching the
/// TS `load` guard which rejects non-objects before parsing).
pub fn parse_terminal_settings(raw: &Map<String, Value>) -> TerminalSettings {
    let get = |k: &str| raw.get(k);
    let bounded_str = |k: &str| -> String {
        get(k)
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect())
            .unwrap_or_default()
    };
    // TS: `typeof raw["fontFamily"] === "string" ? slice(0,200) : default`
    let font_family = match get("fontFamily") {
        Some(Value::String(s)) => s.chars().take(200).collect(),
        _ => TERMINAL_DEFAULTS.font_family.clone(),
    };
    let line_height = match get("lineHeight") {
        None | Some(Value::Null) => None,
        other => Some(num(other, TERMINAL_DEFAULTS.line_height.unwrap_or(1.2), 0.8, 2.5)),
    };
    TerminalSettings {
        font_family,
        font_size: num(get("fontSize"), TERMINAL_DEFAULTS.font_size, 8.0, 32.0),
        line_height,
        scrollback_lines: num(get("scrollbackLines"), TERMINAL_DEFAULTS.scrollback_lines as f64, 100.0, 100_000.0)
            .round() as u64,
        // strict boolean: anything but `true` falls back to OFF
        copy_on_select: get("copyOnSelect").and_then(Value::as_bool) == Some(true),
        copy_start_pattern: bounded_str("copyStartPattern"),
        copy_end_pattern: bounded_str("copyEndPattern"),
    }
}

/// Serialize back to the storage shape (`save(key, value)` parity).
pub fn terminal_settings_json(t: &TerminalSettings) -> Value {
    serde_json::json!({
        "fontFamily": t.font_family,
        "fontSize": t.font_size,
        "lineHeight": t.line_height,
        "scrollbackLines": t.scrollback_lines,
        "copyOnSelect": t.copy_on_select,
        "copyStartPattern": t.copy_start_pattern,
        "copyEndPattern": t.copy_end_pattern,
    })
}

/* -------------------------------- general ------------------------------- */

/// `GeneralSettings`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneralSettings {
    /// Ask before closing a workspace that still has panes.
    pub confirm_close_workspace: bool,
}

pub const GENERAL_DEFAULTS: GeneralSettings = GeneralSettings {
    confirm_close_workspace: false,
};

/// `parseGeneralSettings`.
pub fn parse_general_settings(raw: &Map<String, Value>) -> GeneralSettings {
    GeneralSettings {
        confirm_close_workspace: raw
            .get("confirmCloseWorkspace")
            .and_then(Value::as_bool)
            == Some(true),
    }
}

pub fn general_settings_json(g: &GeneralSettings) -> Value {
    serde_json::json!({ "confirmCloseWorkspace": g.confirm_close_workspace })
}

/* ---------------------------- notifications ---------------------------- */

/// `NotificationPosition` — the toast stack corner/edge
/// (`ToastPosition` vocabulary in `src/components/ui/toast.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotificationPosition {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl NotificationPosition {
    /// `NOTIFICATION_POSITIONS` order.
    pub const ALL: [NotificationPosition; 6] = [
        NotificationPosition::TopLeft,
        NotificationPosition::TopCenter,
        NotificationPosition::TopRight,
        NotificationPosition::BottomLeft,
        NotificationPosition::BottomCenter,
        NotificationPosition::BottomRight,
    ];

    /// Storage-string form (`"top-right"`).
    pub fn as_str(self) -> &'static str {
        match self {
            NotificationPosition::TopLeft => "top-left",
            NotificationPosition::TopCenter => "top-center",
            NotificationPosition::TopRight => "top-right",
            NotificationPosition::BottomLeft => "bottom-left",
            NotificationPosition::BottomCenter => "bottom-center",
            NotificationPosition::BottomRight => "bottom-right",
        }
    }

    /// `POSITION_LABELS` in SettingsModal.tsx.
    pub fn label(self) -> &'static str {
        match self {
            NotificationPosition::TopLeft => "Top left",
            NotificationPosition::TopCenter => "Top center",
            NotificationPosition::TopRight => "Top right",
            NotificationPosition::BottomLeft => "Bottom left",
            NotificationPosition::BottomCenter => "Bottom center",
            NotificationPosition::BottomRight => "Bottom right",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

/// `NotificationsSettings`.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationsSettings {
    /// Screen corner/edge the notice toasts stack from; default
    /// top-right.
    pub position: NotificationPosition,
}

pub const NOTIFICATIONS_DEFAULTS: NotificationsSettings = NotificationsSettings {
    position: NotificationPosition::TopRight,
};

/// `parseNotificationsSettings` — unknown positions fall back to the
/// default.
pub fn parse_notifications_settings(raw: &Map<String, Value>) -> NotificationsSettings {
    NotificationsSettings {
        position: raw
            .get("position")
            .and_then(Value::as_str)
            .and_then(NotificationPosition::from_str)
            .unwrap_or(NOTIFICATIONS_DEFAULTS.position),
    }
}

pub fn notifications_settings_json(n: &NotificationsSettings) -> Value {
    serde_json::json!({ "position": n.position.as_str() })
}

/* --------------------------- settings surface -------------------------- */

/// `SECTIONS` in SettingsModal.tsx — the left nav order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    General,
    Appearance,
    Connections,
    Terminal,
    Diagnostics,
    About,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 6] = [
        SettingsSection::General,
        SettingsSection::Appearance,
        SettingsSection::Connections,
        SettingsSection::Terminal,
        SettingsSection::Diagnostics,
        SettingsSection::About,
    ];

    /// Section nav label.
    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::General => "General",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Connections => "Connections",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Diagnostics => "Diagnostics",
            SettingsSection::About => "About",
        }
    }
}

/// Free-text settings fields the modal edits through the key handler —
/// the DOM `<Input>` analogues. Only `FontFamily` is exposed by the
/// TS settings modal; the copy-report patterns live in PaneCopyDialog
/// (a different surface).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTextField {
    FontFamily,
}

/* ------------------------------ app store ------------------------------ */

/// The three settings sections as one in-memory store — the Rust
/// counterpart of the three module-level `let` bindings + listener
/// sets in `src/lib/settings.ts`. Listeners are not ported: the view
/// re-renders on `cx.notify()` anyway.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    pub terminal: TerminalSettings,
    pub general: GeneralSettings,
    pub notifications: NotificationsSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            terminal: TERMINAL_DEFAULTS.clone(),
            general: GENERAL_DEFAULTS.clone(),
            notifications: NOTIFICATIONS_DEFAULTS.clone(),
        }
    }
}

/// Load-time parse of the three storage values. Non-object JSON (or
/// absent values) yields the section defaults — the TS `load` guard
/// (`typeof value !== "object" || null || array` → defaults) applied
/// per key.
pub fn parse_all(
    terminal: Option<&Value>,
    general: Option<&Value>,
    notifications: Option<&Value>,
) -> AppSettings {
    let object = |v: Option<&Value>| -> Option<Map<String, Value>> {
        match v {
            Some(Value::Object(m)) => Some(m.clone()),
            _ => None,
        }
    };
    AppSettings {
        terminal: object(terminal)
            .map(|m| parse_terminal_settings(&m))
            .unwrap_or_else(|| TERMINAL_DEFAULTS.clone()),
        general: object(general)
            .map(|m| parse_general_settings(&m))
            .unwrap_or_else(|| GENERAL_DEFAULTS.clone()),
        notifications: object(notifications)
            .map(|m| parse_notifications_settings(&m))
            .unwrap_or_else(|| NOTIFICATIONS_DEFAULTS.clone()),
    }
}

impl AppSettings {
    /// `setTerminalSettings` parity: apply a patch then re-run the
    /// parse clamps so out-of-range edits normalize like the TS merge.
    pub fn set_terminal(&mut self, patch: TerminalSettings) {
        // The TS merge keeps unpatched fields; the Rust patch struct is
        // complete, so callers build it from the current value.
        self.terminal = parse_terminal_settings(&terminal_settings_object(&patch));
    }

    /// `setGeneralSettings` parity — strict-bool field, direct assign.
    pub fn set_general(&mut self, patch: GeneralSettings) {
        self.general = parse_general_settings(&general_settings_object(&patch));
    }

    /// `setNotificationsSettings` parity — unknown positions normalize
    /// back to the default inside the parser.
    pub fn set_notifications(&mut self, patch: NotificationsSettings) {
        self.notifications =
            parse_notifications_settings(&notifications_settings_object(&patch));
    }

    /// The settings modal's dirty check (`useMemo` in SettingsModal):
    /// any persisted section differing from defaults, or a non-system
    /// appearance mode. Appearance is compared by the caller — it lives
    /// on the view, not in `AppSettings`.
    pub fn differs_from_defaults(&self, appearance_is_system: bool) -> bool {
        self.terminal != TERMINAL_DEFAULTS
            || self.general != GENERAL_DEFAULTS
            || self.notifications != NOTIFICATIONS_DEFAULTS
            || !appearance_is_system
    }

    /// `restoreDefaults` — terminal + general reset; notifications and
    /// appearance are NOT reset by the TS button either (it only calls
    /// `setTerminalSettings(TERMINAL_DEFAULTS)` +
    /// `setGeneralSettings(GENERAL_DEFAULTS)` + `setAppearanceMode
    /// ("system")` — appearance handled by the caller).
    pub fn restore_defaults(&mut self) {
        self.terminal = TERMINAL_DEFAULTS.clone();
        self.general = GENERAL_DEFAULTS.clone();
    }
}

fn terminal_settings_object(t: &TerminalSettings) -> Map<String, Value> {
    match terminal_settings_json(t) {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

fn general_settings_object(g: &GeneralSettings) -> Map<String, Value> {
    match general_settings_json(g) {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

fn notifications_settings_object(n: &NotificationsSettings) -> Map<String, Value> {
    match notifications_settings_json(n) {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

/* --------------------------------- tests -------------------------------- */

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("expected object"),
        }
    }

    #[test]
    fn terminal_defaults_when_empty() {
        let t = parse_terminal_settings(&Map::new());
        assert_eq!(t, TERMINAL_DEFAULTS);
    }

    #[test]
    fn terminal_clamps_and_floors() {
        let t = parse_terminal_settings(&map(json!({
            "fontSize": 999.0,
            "lineHeight": 0.1,
            "scrollbackLines": 5.0,
            "fontFamily": "x".repeat(300),
        })));
        assert_eq!(t.font_size, 32.0);
        assert_eq!(t.line_height, Some(0.8));
        assert_eq!(t.scrollback_lines, 100);
        assert_eq!(t.font_family.chars().count(), 200);
    }

    #[test]
    fn copy_on_select_strict_boolean() {
        assert!(!parse_terminal_settings(&map(json!({"copyOnSelect": "yes"}))).copy_on_select);
        assert!(parse_terminal_settings(&map(json!({"copyOnSelect": true}))).copy_on_select);
    }

    #[test]
    fn line_height_null_is_auto() {
        let t = parse_terminal_settings(&map(json!({"lineHeight": null})));
        assert_eq!(t.line_height, None);
        let t2 = parse_terminal_settings(&map(json!({"lineHeight": 1.5})));
        assert_eq!(t2.line_height, Some(1.5));
    }

    #[test]
    fn general_strict_bool() {
        assert!(!parse_general_settings(&map(json!({"confirmCloseWorkspace": 1}))).confirm_close_workspace);
        assert!(parse_general_settings(&map(json!({"confirmCloseWorkspace": true}))).confirm_close_workspace);
    }

    #[test]
    fn notification_position_vocab() {
        assert_eq!(
            parse_notifications_settings(&map(json!({"position": "bottom-center"}))).position,
            NotificationPosition::BottomCenter
        );
        assert_eq!(
            parse_notifications_settings(&map(json!({"position": "middle"}))).position,
            NotificationPosition::TopRight
        );
        assert_eq!(NotificationPosition::ALL.len(), 6);
    }

    #[test]
    fn parse_all_rejects_non_objects() {
        let s = parse_all(Some(&json!([1, 2])), Some(&json!("x")), None);
        assert_eq!(s, AppSettings::default());
    }

    #[test]
    fn set_terminal_reclamps() {
        let mut s = AppSettings::default();
        let mut t = s.terminal.clone();
        t.font_size = 500.0;
        s.set_terminal(t);
        assert_eq!(s.terminal.font_size, 32.0);
    }

    #[test]
    fn restore_defaults_keeps_notifications() {
        let mut s = AppSettings::default();
        s.notifications.position = NotificationPosition::BottomLeft;
        s.general.confirm_close_workspace = true;
        s.restore_defaults();
        assert_eq!(s.general, GENERAL_DEFAULTS);
        assert_eq!(s.terminal, TERMINAL_DEFAULTS);
        assert_eq!(s.notifications.position, NotificationPosition::BottomLeft);
    }

    #[test]
    fn json_round_trip() {
        let t = TerminalSettings {
            font_family: "Menlo".into(),
            font_size: 14.5,
            line_height: Some(1.3),
            scrollback_lines: 5000,
            copy_on_select: true,
            copy_start_pattern: "a".into(),
            copy_end_pattern: String::new(),
        };
        let v = terminal_settings_json(&t);
        let m = v.as_object().unwrap();
        assert_eq!(parse_terminal_settings(m), t);
    }
}
