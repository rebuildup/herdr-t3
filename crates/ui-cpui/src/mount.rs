//! Manifest node tree → CPUI element tree (issue #913).
//!
//! Mirrors `renderNode` in `src/story-runner/main.tsx`: `{"text"}` →
//! text leaf, `{"layout"}` → row/column container, `{"component"}` → the
//! ported CPUI component registered in [`crate::components`]. Product
//! components are never duplicated for stories — the registry maps the
//! same `path#Export` refs the Web runner resolves to real `src/`
//! components.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use cpui::{accesskit::Role, Ui};
use serde_json::Value;

use crate::components;
use crate::manifest::Node;
use crate::tokens::{gap_px, Tokens};

/// Per-run mount state shared through the recursive render.
pub struct MountCx {
    pub tokens: Tokens,
    pub dark: bool,
    /// First declared `role` expectation used by `--inject-fault
    /// drop-first-role-node` (self-proof, mirrors the Web runner).
    pub drop: Option<crate::manifest::RoleExpect>,
    /// Component-node index dropped by the fault, and the running
    /// counter reset at each `render_case` (one App::ui pass).
    pub drop_index: Option<usize>,
    pub node_counter: usize,
    /// Interaction events recorded by components (e.g. `click:Default`).
    pub events: Vec<String>,
    /// `--inject-fault drop-first-asset`: suppress the glyph of the
    /// first icon-bearing component (Asset axis self-proof).
    pub drop_asset: bool,
    /// Component-node index whose glyph is suppressed (stable across
    /// frame passes, like `drop_index`).
    pub asset_drop_index: Option<usize>,
    /// Index of the component node currently rendering (set by the
    /// mount before each `def.render` call).
    pub component_index: usize,
    /// Icon/glyph elements painted this pass (Asset axis observation).
    pub assets_icon: usize,
    pub assets_svg: usize,
    /// `<img>`-bucket assets (bundled raster/SVG `<img>` elements).
    pub assets_img: usize,
    /// `ToggleGroup` context: (variant, size) inherited by
    /// `ToggleGroupItem` children — the static mount's stand-in for
    /// React context.
    pub toggle_group: Option<(String, String)>,
    /// `Empty` size context inherited by `EmptyTitle`/
    /// `EmptyDescription` — same React-context stand-in.
    pub empty_size: Option<String>,
    /// `SidebarProvider` open state (`defaultOpen` prop) read by
    /// `Sidebar`/`SidebarMenuButton` — React-context stand-in.
    pub sidebar_open: Option<bool>,
    /// `WorkspaceBreadcrumbItem` `current` flag inherited by descendant
    /// text — React-context/CSS-inheritance stand-in.
    pub breadcrumb_current: Option<bool>,
    /// Story content width (`viewport.width - 2 * 24px` root padding).
    /// Anchored popups approximate `--anchor-width` with it — the
    /// static mount has no trigger element to measure.
    pub content_width: f32,
    /// `--inject-fault inflate-first-node`: pad the first component
    /// node by 40px (Geometry/Pixel axis self-proof).
    pub inflate: bool,
    pub inflated: bool,
    /// Editable text state per component-node index — the static
    /// mount's stand-in for React state on `ui.text_input` widgets
    /// (issue #952). Keyed by `component_index`, seeded from the
    /// `value` prop on first mount.
    pub inputs: HashMap<usize, Rc<RefCell<String>>>,
    /// Toast ids in their exit transition — persists across frames
    /// like React state; the static mount has no transition clock so
    /// "ending" toasts keep rendering (issue #956).
    pub ending_toasts: std::collections::HashSet<String>,
    /// `GitSurfaceFixture` interactive state per component-node index —
    /// the static mount's stand-in for the fixture's `useState` slots
    /// (section, selections, form fields, mutation outcomes). Unlike
    /// sibling fixtures whose clicks are evidence-only noops, the git
    /// story asserts post-click notices/detail (`then.text`), so the
    /// state is real (issue #939).
    pub git: HashMap<usize, std::rc::Rc<std::cell::RefCell<crate::components::git_surface::GitFixtureState>>>,
    /// `CheckpointsSurfaceFixture` state per component-node index —
    /// the fixture's `useState` slots (issue #939 checkpoints port).
    pub checkpoints:
        HashMap<usize, Rc<RefCell<crate::components::checkpoints_surface::CheckpointsFixtureState>>>,
}

impl MountCx {
    pub fn new(tokens: Tokens, dark: bool) -> Self {
        MountCx {
            tokens,
            dark,
            drop: None,
            drop_index: None,
            node_counter: 0,
            events: Vec::new(),
            drop_asset: false,
            asset_drop_index: None,
            content_width: 0.0,
            toggle_group: None,
            empty_size: None,
            sidebar_open: None,
            breadcrumb_current: None,
            component_index: 0,
            assets_icon: 0,
            assets_svg: 0,
            assets_img: 0,
            inflate: false,
            inflated: false,
            inputs: HashMap::new(),
            ending_toasts: std::collections::HashSet::new(),
            git: HashMap::new(),
            checkpoints: HashMap::new(),
        }
    }
}

/// Render one manifest node. `fill_width` is set only for the case root:
/// the Web mount renders the root as a block-level child of
/// `#story-root`, while nested nodes are flex items sized to content.
pub fn render_node(ui: &mut Ui<'_>, node: &Node, cx: &mut MountCx, fill_width: bool) {
    match node {
        Node::Text { text } => {
            ui.text(text.clone()).truncate();
        }
        Node::Layout {
            layout,
            gap,
            align,
            fill,
            children,
        } => {
            // `grid-cols-2` (Tailwind): a row whose children each take an
            // equal share — the `w_fill` pair pattern used by surface
            // ports; CPUI flex has no `flex_1`.
            let grid_cols = layout == "grid-cols-2";
            let container = if layout == "row" || grid_cols {
                ui.row()
            } else {
                ui.column()
            };
            let container = container.gap(gap_px(gap.as_deref()));
            // The Web runner applies `ALIGN[node.align ?? "start"]` —
            // an omitted align means items-start, not the CSS
            // align-items default (stretch). Keep the legs identical.
            let container = match align.as_deref() {
                Some("center") => container.items_center(),
                Some("end") => container.items_end(),
                Some("baseline") => container.items_baseline(),
                _ => container.items_start(),
            };
            // `grid-cols-2` and `fill` nodes are block-level in CSS —
            // they always fill their container, unlike a nested flex
            // item sized to content.
            let container = if fill_width || grid_cols || *fill {
                container.w_fill()
            } else {
                container
            };
            container.children(|ui| {
                for child in children {
                    if grid_cols {
                        ui.column()
                            .w_fill()
                            .children(|ui| render_node(ui, child, cx, false));
                    } else {
                        render_node(ui, child, cx, false);
                    }
                }
            });
        }
        Node::Component {
            component,
            props,
            children,
        } => {
            if let Some(def) = components::lookup(component) {
                let index = cx.node_counter;
                cx.node_counter += 1;
                if cx.drop_index.is_none() && drop_matches(cx, def.a11y_role, children) {
                    cx.drop_index = Some(index);
                }
                if cx.drop_index == Some(index) {
                    return;
                }
                if cx.drop_asset && def.has_icon && cx.asset_drop_index.is_none() {
                    cx.asset_drop_index = Some(index);
                }
                cx.component_index = index;
                let padded = cx.inflate && !cx.inflated;
                if padded {
                    cx.inflated = true;
                    // 40px padding on every side — the Web leg's
                    // `inflate-first-node` fault applies the same
                    // padding to its first matched element.
                    ui.column().p(40.0).children(|ui| {
                        (def.render)(ui, props.as_ref().unwrap_or(&Value::Null), children, cx);
                    });
                } else {
                    (def.render)(ui, props.as_ref().unwrap_or(&Value::Null), children, cx);
                }
            } else {
                ui.text(format_args!("⚠ unmapped component {component}"))
                    .text_color(cx.tokens.destructive);
            }
        }
    }
}

/// Whether this component node is the first node matching the injected
/// drop spec. Role comes from the registry (the a11y role the component
/// emits); label/text match against the node's text content, mirroring
/// the Web runner's `findMatches` on rendered output.
fn drop_matches(cx: &MountCx, a11y_role: Option<&'static str>, children: &[Node]) -> bool {
    let Some(spec) = &cx.drop else { return false };
    let Some(role) = a11y_role else { return false };
    if spec.role != role {
        return false;
    }
    let content = children.iter().map(Node::text_content).collect::<String>();
    if let Some(label) = &spec.label {
        let l = label.trim();
        if !(content.trim() == l || content.contains(l) || l.contains(content.trim())) {
            return false;
        }
    }
    if let Some(text) = &spec.text {
        if !content.contains(text.as_str()) {
            return false;
        }
    }
    true
}

/// Components whose Web source is `position: fixed`/`absolute` against
/// the viewport (e.g. `ui/sidebar.tsx`'s `fixed inset-y-0` aside). They
/// escape the `#story-root` `p-6` padding on the Web leg, so the CPUI
/// mount must skip its equivalent 24px inset for parity.
const VIEWPORT_FIXED_COMPONENTS: &[&str] = &["src/shell/WorkspaceSidebar.tsx#SidebarFixture"];

/// Render the whole case root inside the story canvas: T3
/// `#story-root` equivalent — `min-h-screen bg-background p-6
/// text-foreground`.
pub fn render_case(ui: &mut Ui<'_>, root: Option<&Node>, cx: &mut MountCx) {
    cx.node_counter = 0;
    cx.assets_icon = 0;
    cx.assets_svg = 0;
    cx.inflated = false;
    cx.assets_img = 0;
    let viewport_fixed = matches!(
        root,
        Some(Node::Component { component, .. })
            if VIEWPORT_FIXED_COMPONENTS.contains(&component.as_str())
    );
    ui.column()
        .w_fill()
        .h_fill()
        .p(if viewport_fixed { 0.0 } else { 24.0 })
        .gap(0.0)
        .bg(cx.tokens.background)
        .text_color(cx.tokens.foreground)
        .children(|ui| {
            if let Some(root) = root {
                render_node(ui, root, cx, true);
            }
        });
}

/// AccessKit role → the ARIA-style role string manifests assert.
/// Mirrors the Web runner's `roleOf` vocabulary; unmapped roles fall
/// back to their lowercased variant name so diffs stay visible.
pub fn role_name(role: Role) -> String {
    use Role as R;
    let name = match role {
        R::Button => "button",
        R::Link => "link",
        R::TextInput | R::MultilineTextInput | R::PasswordInput => "textbox",
        R::ComboBox => "combobox",
        R::Heading => "heading",
        R::Image => "img",
        R::Navigation => "navigation",
        R::List => "list",
        R::ListItem => "listitem",
        R::Dialog => "dialog",
        R::Alert => "alert",
        R::Status => "status",
        R::ProgressIndicator => "progressbar",
        R::Label => "label",
        R::CheckBox => "checkbox",
        R::RadioButton => "radio",
        R::Switch => "switch",
        R::Slider => "slider",
        R::Tab => "tab",
        R::TabList => "tablist",
        R::Menu => "menu",
        R::MenuItem => "menuitem",
        R::MenuBar => "menubar",
        R::Tooltip => "tooltip",
        R::Group => "group",
        R::Form => "form",
        R::Table => "table",
        R::Row => "row",
        R::Cell => "cell",
        R::ColumnHeader => "columnheader",
        R::RowHeader => "rowheader",
        R::ListBox => "listbox",
        R::ListBoxOption => "option",
        R::Tree => "tree",
        R::TreeItem => "treeitem",
        R::Toolbar => "toolbar",
        R::ScrollBar => "scrollbar",
        R::Meter => "meter",
        // AccessKit has no separator role; `Separator` components emit
        // `Role::Splitter` as the carrier and observe as ARIA
        // "separator" (issue #935).
        R::Splitter => "separator",
        R::Timer => "timer",
        R::Log => "log",
        R::Marquee => "marquee",
        R::Note => "note",
        R::Term => "term",
        _ => return format!("{role:?}").to_lowercase(),
    };
    name.to_string()
}
