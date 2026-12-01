//! CPUI implementations of the product components the shared story
//! manifests reference (issue #913). Each entry maps the same
//! `path#Export` ref the Web runner resolves in `src/` to the CPUI port;
//! `a11y_role` is the primary AccessKit role the component emits, used
//! by fault injection (`drop-first-role-node`).

use cpui::Ui;
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;

pub type ComponentFn = fn(&mut Ui<'_>, &Value, &[Node], &mut MountCx);

pub struct ComponentDef {
    pub render: ComponentFn,
    pub a11y_role: Option<&'static str>,
    /// Whether the component paints an icon/glyph asset (Asset axis).
    pub has_icon: bool,
}

/// Look up the CPUI port for a manifest component ref
/// (`src/path.tsx#Export`). Returns `None` for refs with no port yet —
/// the mount renders a visible marker so missing ports fail loudly.
pub fn lookup(component_ref: &str) -> Option<ComponentDef> {
    let (path, name) = component_ref.split_once('#')?;
    let def = match (path, name) {
        ("src/components/ui/button.tsx", "Button") => ComponentDef {
            render: button::render,
            a11y_role: Some("button"),
            has_icon: false,
        },
        ("src/components/ui/alert.tsx", "Alert") => ComponentDef {
            render: alert::render_alert,
            a11y_role: Some("alert"),
            has_icon: false,
        },
        ("src/components/ui/alert.tsx", "AlertTitle")
        | ("src/components/ui/alert.tsx", "AlertDescription")
        | ("src/components/ui/alert.tsx", "AlertAction") => ComponentDef {
            render: alert::render_slot,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/spinner.tsx", "Spinner") => ComponentDef {
            render: spinner::render,
            a11y_role: Some("status"),
            has_icon: true,
        },
        ("src/components/surfaceLayout.tsx", "SurfaceLoadingRows") => ComponentDef {
            render: surface::render_loading_rows,
            a11y_role: Some("status"),
            has_icon: false,
        },
        ("src/components/surfaceLayout.tsx", "SurfaceSkeletonRows") => ComponentDef {
            render: surface::render_skeleton_rows,
            a11y_role: Some("status"),
            has_icon: false,
        },
        ("src/components/ui/badge.tsx", "Badge") => ComponentDef {
            render: badge::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/status-badge.tsx", "StatusBadge") => ComponentDef {
            render: badge::render_status,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/kbd.tsx", "Kbd") => ComponentDef {
            render: kbd::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/kbd.tsx", "KbdGroup") => ComponentDef {
            render: kbd::render_group,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/separator.tsx", "Separator") => ComponentDef {
            render: separator::render,
            a11y_role: Some("separator"),
            has_icon: false,
        },
        ("src/components/ui/skeleton.tsx", "Skeleton") => ComponentDef {
            render: skeleton::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/switch.tsx", "Switch") => ComponentDef {
            render: switch::render,
            a11y_role: Some("switch"),
            has_icon: false,
        },
        ("src/components/ui/toggle.tsx", "Toggle") => ComponentDef {
            render: toggle::render_toggle,
            a11y_role: Some("button"),
            has_icon: false,
        },
        ("src/components/ui/toggle-group.tsx", "ToggleGroup") => ComponentDef {
            render: toggle::render_group,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/toggle-group.tsx", "ToggleGroupItem")
        | ("src/components/ui/toggle-group.tsx", "Toggle") => ComponentDef {
            render: toggle::render_toggle,
            a11y_role: Some("button"),
            has_icon: false,
        },
        _ => return None,
    };
    Some(def)
}

pub mod alert;
pub mod badge;
pub mod button;
pub mod kbd;
pub mod separator;
pub mod skeleton;
pub mod spinner;
pub mod surface;
pub mod switch;
pub mod toggle;
