//! CPUI port of `src/components/ProjectsSurface.tsx` (issue #939) —
//! `projects.surface` slice, mounted through `ProjectsSurfaceFixture`.
//!
//! There is no module store here: the surface resolves `capability` and
//! `list` through `plugin_call` in effects. The fixture installs a
//! story-only `seedProjectsPluginCallForStory` stub in `projects.ts`
//! returning canned docs; this port reads the same fixture props
//! directly — the CPUI leg has no bridge/plugin store yet (#940).
//! `DetailSection` needs a selected project (`selectedId` is
//! component-local state) and never mounts statically; the skeleton
//! probe transient, discover results, register form submission and
//! every mutation callback are interaction-layer and recorded as
//! diffs. `font-mono` ids/paths flatten into surrounding runs,
//! `FolderSearch` approximates to `Folder`, and `tabular-nums` is
//! flattened into the count text.

use cpui::accesskit::Role;
use cpui::{IconName, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::badge;
use super::button;
use super::input;
use super::overlay::{prop_str, surface, text};
use super::switch;

// ------------------------------------------------------------------
// prop helpers / fixture model
// ------------------------------------------------------------------

fn jget<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key)
}

fn jstr<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn jbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn jarr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| {
        if x.is_null() {
            None
        } else {
            x.as_str().map(str::to_string)
        }
    })
}

struct Project {
    id: String,
    title: String,
    repo_count: usize,
    pinned: bool,
    archived: bool,
}

struct Cap {
    commands: Vec<String>,
    mutation_commands: Vec<String>,
}

impl Cap {
    fn supports(&self, command: &str) -> bool {
        self.commands.iter().any(|c| c == command)
    }
    fn supports_mutation(&self, entry: &str) -> bool {
        self.mutation_commands.iter().any(|c| c == entry)
    }
}

/// `capability: null` → every plugin_call rejects → `cap === null`
/// (boundary unavailable). Omitted → the fixture's default rich doc.
fn parse_cap(props: &Value) -> Option<Cap> {
    match jget(props, "capability") {
        Some(v) if v.is_null() => None,
        Some(v) => Some(Cap {
            commands: jarr(v, "commands")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            mutation_commands: jarr(v, "mutationCommands")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        }),
        None => Some(Cap {
            commands: [
                "capability",
                "list",
                "show",
                "discover",
                "repos",
                "settings",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            mutation_commands: [
                "update",
                "register",
                "pin",
                "unpin",
                "archive",
                "unarchive",
                "settings set",
                "settings unset",
                "repos add",
                "repos remove",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        }),
    }
}

struct ListState {
    /// `true` → the `list` call rejected; carries the classified detail.
    error: Option<String>,
    projects: Vec<Project>,
}

fn parse_list(props: &Value) -> ListState {
    let Some(v) = jget(props, "list") else {
        return ListState {
            error: None,
            projects: vec![],
        };
    };
    ListState {
        error: opt_str(jget(v, "error")),
        projects: jarr(v, "projects")
            .iter()
            .map(|p| Project {
                id: jstr(p, "id").unwrap_or("").to_string(),
                title: jstr(p, "title").unwrap_or("").to_string(),
                repo_count: jarr(p, "repos").len(),
                pinned: jbool(p, "pinned"),
                archived: jbool(p, "archived"),
            })
            .collect(),
    }
}

// ------------------------------------------------------------------
// painters (same conventions as secrets_surface.rs / surface.rs)
// ------------------------------------------------------------------

fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 12.0, cx.tokens.muted_foreground);
}

fn fg_text(ui: &mut Ui<'_>, s: &str, size: f32, medium: bool, cx: &MountCx) {
    let t = ui
        .text(s.to_string())
        .text_size(size)
        .text_color(cx.tokens.foreground);
    drop(if medium { t.font_medium() } else { t });
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

/// `SurfacePanelHeader` title — `h2.text-sm.font-medium` (14px/20px
/// line box), semantic label = textContent.
fn panel_heading(ui: &mut Ui<'_>, title: &str, cx: &MountCx) {
    surface(ui, Role::Heading, title, true, false, |ui| {
        ui.row().w_fill().h(20.0).items_center().children(|ui| {
            fg_text(ui, title, 14.0, true, cx);
        });
    });
}

/// `SurfacePanelHeader` description — `p.text-xs.text-muted-foreground`
/// (12px/16px line box).
fn panel_description(ui: &mut Ui<'_>, desc: &str, cx: &MountCx) {
    ui.row().w_fill().h(16.0).items_center().children(|ui| {
        muted_text(ui, desc, cx);
    });
}

/// Section header row: shrink-to-content title column (the Web h2
/// stretches to the widest of title/description inside the flex
/// header), optional description, right-aligned action slot.
fn section_header(
    ui: &mut Ui<'_>,
    title: &str,
    desc: Option<&str>,
    cx: &mut MountCx,
    actions: impl FnOnce(&mut Ui<'_>, &mut MountCx),
) {
    ui.row()
        .w_fill()
        .items_start()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            ui.column().min_w(0.0).gap(2.0).children(|ui| {
                panel_heading(ui, title, cx);
                if let Some(d) = desc {
                    panel_description(ui, d, cx);
                }
            });
            ui.row()
                .items_center()
                .gap(4.0)
                .children(|ui| actions(ui, cx));
        });
}

/// `SurfaceSection` — `flex flex-col gap-2`.
fn section(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    ui.column().w_fill().gap(8.0).children(|ui| build(ui, cx));
}

/// `SurfaceGroup` container — `rounded-xl border border-border/60
/// bg-card/40 overflow-hidden`. Row separators are emitted by the
/// callers (divide-y hairlines are plain 1px rows, not Separator
/// components — the Web borders emit no semantic node).
fn group(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    let border = cx.tokens.border.alpha(0.6);
    let card = cx.tokens.card.alpha(0.4);
    ui.column()
        .w_fill()
        .rounded(12.0)
        .border(1.0, border)
        .bg(card)
        .children(|ui| build(ui, cx));
}

fn hairline(ui: &mut Ui<'_>, cx: &MountCx) {
    ui.row()
        .w_fill()
        .h(1.0)
        .bg(cx.tokens.border.alpha(0.5))
        .children(|_| {});
}

/// `SurfaceRow` — `px-4 py-2.5` with optional h3 title + text-xs
/// description. Title headings are block-level (fill width, h20).
fn surface_row(ui: &mut Ui<'_>, title: Option<&str>, desc: Option<&str>, cx: &mut MountCx) {
    ui.column()
        .w_fill()
        .px(16.0)
        .py(10.0)
        .gap(2.0)
        .children(|ui| {
            if let Some(t) = title {
                surface(ui, Role::Heading, t, true, false, |ui| {
                    ui.row().w_fill().h(20.0).items_center().children(|ui| {
                        fg_text(ui, t, 14.0, true, cx);
                    });
                });
            }
            if let Some(d) = desc {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    muted_text(ui, d, cx);
                });
            }
        });
}

fn icon_node() -> Node {
    Node::Component {
        component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
        props: Some(json!({ "size": "sm", "refreshing": false })),
        children: vec![],
    }
}

/// `Button size="icon-sm" variant="ghost" aria-label="Refresh projects"`
/// — refresh glyph child via the registered RefreshIcon component.
fn refresh_button(ui: &mut Ui<'_>, cx: &mut MountCx) {
    button::render(
        ui,
        &json!({ "size": "icon-sm", "variant": "ghost", "aria-label": "Refresh projects" }),
        &[icon_node()],
        cx,
    );
}

/// Lucide glyph on a square canvas — counts one `icon` asset like the
/// web leg's `svg.lucide` bucket.
fn glyph(ui: &mut Ui<'_>, name: IconName, size: f32, color: cpui::Color, cx: &mut MountCx) {
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    let (iw, ih, idx) = super::overlay::icon_canvas_metrics(cx, size);
    ui.canvas(iw, ih).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(
            name,
            Rect::new(1.0 + idx, 1.0, size - 2.0, size - 2.0),
            color,
        );
    });
}

/// `Button size="icon-sm" variant="secondary"` with a lucide glyph —
/// hand-rolled from the same size/variant tables because
/// `button::render` cannot host a glyph child node.
fn icon_secondary_button(ui: &mut Ui<'_>, cx: &mut MountCx, icon: IconName, aria: &str) {
    let prev_icon = cx.in_button_icon;
    cx.in_button_icon = true;
    let spec = button::size_spec("icon-sm");
    let look = button::variant_look("secondary", &cx.tokens, cx.dark);
    ui.stack().children(|ui| {
        let mut row = ui
            .row()
            .w(spec.w.unwrap_or(28.0))
            .h(spec.h)
            .rounded(4.0)
            .items_center()
            .justify_center();
        if let Some(bg) = look.bg {
            row = row.bg(bg);
        }
        row.children(|ui| {
            glyph(ui, icon, 16.0, look.fg, cx);
        });
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .rounded(4.0)
            .aria_role(Role::Button)
            .aria_label(aria.to_string())
            .paint(|_| {});
    });

    cx.in_button_icon = prev_icon;
}

// ------------------------------------------------------------------
// sections
// ------------------------------------------------------------------

fn project_row(ui: &mut Ui<'_>, project: &Project, first: bool, cx: &mut MountCx) {
    if !first {
        hairline(ui, cx);
    }
    // `<button class="flex w-full items-center gap-2 px-3 py-2.5
    // sm:px-4">` — label is the concatenated textContent (title + id +
    // badge labels + "N repos", no separators).
    let mut label = format!("{}{}", project.title, project.id);
    if project.pinned {
        label.push_str("Pinned");
    }
    if project.archived {
        label.push_str("Archived");
    }
    let n = project.repo_count;
    label.push_str(&format!("{n} repo{}", if n == 1 { "" } else { "s" }));
    ui.column().w_fill().children(|ui| {
        surface(ui, Role::Button, &label, true, false, |ui| {
            ui.row()
                .w_fill()
                .items_center()
                .gap(8.0)
                .px(16.0)
                .py(10.0)
                .children(|ui| {
                    ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                        // title `text-sm font-medium` (14px/20px)
                        ui.row().w_fill().h(20.0).items_center().children(|ui| {
                            fg_text(ui, &project.title, 14.0, true, cx);
                        });
                        // id `font-mono text-xs` (12px/16px)
                        ui.row().w_fill().h(16.0).items_center().children(|ui| {
                            muted_text(ui, &project.id, cx);
                        });
                    });
                    if project.pinned {
                        status_badge(ui, "info", "Pinned", cx);
                    }
                    if project.archived {
                        status_badge(ui, "neutral", "Archived", cx);
                    }
                    muted_text(
                        ui,
                        &format!("{} repo{}", n, if n == 1 { "" } else { "s" }),
                        cx,
                    );
                });
        });
    });
}

fn projects_section(ui: &mut Ui<'_>, cap: &Option<Cap>, list: &ListState, cx: &mut MountCx) {
    section(ui, cx, |ui, cx| {
        // Header: title + action slot (Show-archived switch + Refresh).
        section_header(ui, "Projects", None, cx, |ui, cx| {
            ui.row().items_center().gap(8.0).children(|ui| {
                // `<label class="flex items-center gap-2 text-xs
                // text-muted-foreground">` — switch + text; the web
                // accName comes from the label element, mirrored via
                // the switch's aria-label prop.
                ui.row().items_center().gap(8.0).children(|ui| {
                    switch::render_switch(
                        ui,
                        &json!({ "checked": false, "aria-label": "Show archived" }),
                        &[],
                        cx,
                    );
                    ui.row().h(16.0).items_center().children(|ui| {
                        muted_text(ui, "Show archived", cx);
                    });
                });
                refresh_button(ui, cx);
            });
        });

        // `listSupported === false` covers both cap===null (boundary
        // unavailable) and an empty commands list — same chrome.
        let supported = cap.as_ref().map(|c| c.supports("list")).unwrap_or(false);
        if !supported {
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some("Not supported by this plugin version"), None, cx);
            });
            return;
        }
        if let Some(err) = &list.error {
            // Web leg: the fixture stub throws
            // `Error("story: seeded list failure")` with
            // `code: "plugin_error"`, and `projectsErrorText` renders
            // `plugin error — {classified detail}` where the detail is
            // the thrown message. The CPUI fixture carries only the
            // seeded detail prop, so the `story:` message prefix is
            // reproduced here — it exists solely in story fixtures.
            group(ui, cx, |ui, cx| {
                surface_row(
                    ui,
                    Some("List failed"),
                    Some(&format!("plugin error — story: {err}")),
                    cx,
                );
            });
            return;
        }
        if list.projects.is_empty() {
            group(ui, cx, |ui, cx| {
                surface_row(
                    ui,
                    Some("No projects registered"),
                    Some("Discover repos from session panes or register a repo path below."),
                    cx,
                );
            });
            return;
        }
        group(ui, cx, |ui, cx| {
            for (i, project) in list.projects.iter().enumerate() {
                project_row(ui, project, i == 0, cx);
            }
        });
    });
}

fn discover_section(ui: &mut Ui<'_>, cap: &Option<Cap>, cx: &mut MountCx) {
    let Some(cap) = cap else {
        // `cap === null` → plugin boundary unavailable chrome.
        section(ui, cx, |ui, cx| {
            section_header(ui, "Discover", None, cx, |_, _| {});
            group(ui, cx, |ui, cx| {
                surface_row(
                    ui,
                    Some("Projects plugin unavailable"),
                    Some("Install or enable rebuildup.projects on this host and reopen."),
                    cx,
                );
            });
        });
        return;
    };
    if !cap.supports("discover") {
        section(ui, cx, |ui, cx| {
            section_header(ui, "Discover", None, cx, |_, _| {});
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some("Not supported by this plugin version"), None, cx);
            });
        });
        return;
    }
    // `result === null` statically (discover runs on click) — header
    // only, no group body.
    section(ui, cx, |ui, cx| {
        section_header(
            ui,
            "Discover",
            Some("Git repositories found in session panes that are not yet registered."),
            cx,
            |ui, cx| {
                // `FolderSearchIcon` — no cpui-icons glyph; `Folder`
                // approximates (recorded diff).
                icon_secondary_button(ui, cx, IconName::Folder, "Discover repositories");
            },
        );
    });
}

fn labeled_field(ui: &mut Ui<'_>, label: &str, placeholder: &str, width: Sizing, cx: &mut MountCx) {
    ui.column().w(width).min_w(0.0).gap(4.0).children(|ui| {
        ui.row().h(16.0).items_center().children(|ui| {
            muted_text(ui, label, cx);
        });
        input::render(ui, &json!({ "placeholder": placeholder }), &[], cx);
    });
}

fn register_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if !cap.supports_mutation("register") {
        return;
    }
    section(ui, cx, |ui, cx| {
        section_header(ui, "Register project", None, cx, |_, _| {});
        // `SurfaceGroup divided={false}` — same chrome, no hairlines.
        group(ui, cx, |ui, cx| {
            // `SurfaceRow` — px-4 py-2.5, children only (no title).
            ui.column()
                .w_fill()
                .px(16.0)
                .py(10.0)
                .gap(2.0)
                .children(|ui| {
                    // `grid gap-2 sm:grid-cols-4` — repo path spans two
                    // columns; Percent approximates the 2/4 + 1/4 + 1/4
                    // split of the ~1304px grid.
                    ui.row().w_fill().gap(8.0).children(|ui| {
                        labeled_field(ui, "Repo path", "path/to/repo", Sizing::Percent(0.497), cx);
                        labeled_field(ui, "Title", "optional", Sizing::Percent(0.245), cx);
                        labeled_field(ui, "Id", "optional", Sizing::Percent(0.245), cx);
                    });
                    ui.row().w_fill().pt(8.0).children(|ui| {
                        // `<Button size="sm" variant="secondary"
                        // disabled>` — path is empty statically.
                        button::render(
                            ui,
                            &json!({
                                "size": "sm",
                                "variant": "secondary",
                                "disabled": true,
                            }),
                            &[Node::Text {
                                text: "Register".to_string(),
                            }],
                            cx,
                        );
                    });
                });
        });
    });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let machine = prop_str(props, "machine").unwrap_or("local");
    let cap = parse_cap(props);
    let list = parse_list(props);

    // `DialogPanel scrollAreaClassName="min-h-0 flex-1"` — `p-6
    // space-y-4` scroll body.
    ui.column().w_fill().gap(16.0).p(24.0).children(|ui| {
        // Header description — `text-sm text-muted-foreground`
        // (14px/20px line box).
        ui.row().w_fill().h(20.0).items_center().children(|ui| {
            text(
                ui,
                &format!(
                    "Project registry on {machine} via the host's projects plugin — multi-repo grouping, pin/archive, settings overrides."
                ),
                14.0,
                cx.tokens.muted_foreground,
            );
        });

        // `flex flex-col gap-6` section stack.
        ui.column().w_fill().gap(24.0).children(|ui| {
            projects_section(ui, &cap, &list, cx);
            discover_section(ui, &cap, cx);
            if let Some(c) = &cap {
                register_section(ui, c, cx);
            }
        });
    });
}
