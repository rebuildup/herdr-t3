//! CPUI port of `src/components/SecretsSurface.tsx` (issue #939) —
//! `secrets.surface` slice, mounted through `SecretsSurfaceFixture`.
//!
//! The fixture props are a JSON-safe stand-in for the seeded
//! `SecretsMachineState`: `SecretsSurfaceFixture` (web) writes the
//! module store, while this port reads the same props directly — the
//! CPUI leg has no bridge/plugin store yet (#940). The refresh /
//! probe / resolve / inject / run callbacks and their busy states are
//! interaction-layer and recorded as diffs; `selected` starts empty,
//! so binding rows render unselected and Mutations shows its
//! "select at least one binding" note. `font-mono` spans flatten into
//! the surrounding text runs, `/70`/`/80` muted alphas into the base
//! muted tone, and `toLocaleString`-free content renders verbatim.

use cpui::accesskit::Role;
use cpui::{IconName, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::badge;
use super::button;
use super::overlay::{prop_str, surface, text};

// ------------------------------------------------------------------
// prop helpers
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

fn has_command(cap: &Cap, name: &str) -> bool {
    cap.commands.iter().any(|c| c == name)
}

fn supports_mutation(cap: &Cap, name: &str) -> bool {
    const ALLOWLIST: [&str; 2] = ["run", "inject"];
    if !ALLOWLIST.contains(&name) || !has_command(cap, name) {
        return false;
    }
    // `mutation_commands` empty = plugin predates the field (v0.1.x):
    // membership in `commands` alone gates. Non-empty = explicit list.
    cap.mutation_commands.is_empty() || cap.mutation_commands.iter().any(|c| c == name)
}

// ------------------------------------------------------------------
// fixture model
// ------------------------------------------------------------------

struct Cli {
    bin: Option<String>,
    available: bool,
    version: Option<String>,
    detail: Option<String>,
}

struct Reachability {
    status: String,
    detail: Option<String>,
}

struct Provider {
    name: Option<String>,
    domain: Option<String>,
    cli: Option<Cli>,
    project_id_configured: bool,
    reachability: Option<Reachability>,
}

struct Binding {
    name: String,
    env: Option<String>,
    project_id: Option<String>,
    refr: Option<String>,
}

struct InvalidBinding {
    name: String,
    error: Option<String>,
}

struct Cap {
    contract: String,
    version: String,
    plugin: Option<String>,
    provider: Option<Provider>,
    bindings: Vec<Binding>,
    invalid_bindings: Vec<InvalidBinding>,
    config_warnings: Vec<String>,
    commands: Vec<String>,
    mutation_commands: Vec<String>,
    generated_at: Option<String>,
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

fn parse_cap(v: &Value) -> Cap {
    let p = jget(v, "provider").filter(|x| !x.is_null());
    let cli = p
        .and_then(|p| jget(p, "cli"))
        .filter(|c| !c.is_null())
        .map(|c| Cli {
            bin: opt_str(jget(c, "bin")),
            available: jbool(c, "available"),
            version: opt_str(jget(c, "version")),
            detail: opt_str(jget(c, "detail")),
        });
    let reach = p
        .and_then(|p| jget(p, "reachability"))
        .filter(|r| !r.is_null())
        .map(|r| Reachability {
            status: jstr(r, "status").unwrap_or("").to_string(),
            detail: opt_str(jget(r, "detail")),
        });
    Cap {
        contract: jstr(v, "contract")
            .unwrap_or("herdr-plugins.secrets/v1")
            .to_string(),
        version: jstr(v, "version").unwrap_or("0.9.0").to_string(),
        plugin: opt_str(jget(v, "plugin")),
        provider: p.map(|p| Provider {
            name: opt_str(jget(p, "name")),
            domain: opt_str(jget(p, "domain")),
            cli,
            project_id_configured: jbool(p, "projectIdConfigured"),
            reachability: reach,
        }),
        bindings: jarr(v, "bindings")
            .iter()
            .map(|b| Binding {
                name: jstr(b, "name").unwrap_or("").to_string(),
                env: opt_str(jget(b, "env")),
                project_id: opt_str(jget(b, "projectId")),
                refr: opt_str(jget(b, "ref")),
            })
            .collect(),
        invalid_bindings: jarr(v, "invalidBindings")
            .iter()
            .map(|b| InvalidBinding {
                name: jstr(b, "name").unwrap_or("").to_string(),
                error: opt_str(jget(b, "error")),
            })
            .collect(),
        config_warnings: jarr(v, "configWarnings")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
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
        generated_at: opt_str(jget(v, "generatedAt")),
    }
}

// ------------------------------------------------------------------
// painters (same conventions as mcp_surface.rs)
// ------------------------------------------------------------------

fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 11.0, cx.tokens.muted_foreground);
}

/// `font-mono text-2xs` spans carry no color class on the web leg —
/// they inherit the foreground, not the muted tone.
fn mono_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 11.0, cx.tokens.foreground);
}

/// Standalone `text-2xs` paragraph (`<p>`) — the CSS line box is 16px.
fn prose_line(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    ui.row().w_fill().h(16.0).items_center().children(|ui| {
        muted_text(ui, s, cx);
    });
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

fn text_node(s: &str) -> Node {
    Node::Text {
        text: s.to_string(),
    }
}

fn icon_node() -> Node {
    Node::Component {
        component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
        props: Some(json!({ "size": "sm", "refreshing": false })),
        children: vec![],
    }
}

/// `resolveStatus` — capability/binding status → StatusBadge tone.
fn resolve_status(status: &str) -> &'static str {
    match status {
        "resolved" | "ok" => "ok",
        "unresolved" | "auth_missing" | "config_error" => "error",
        "provider_unreachable" | "provider_error" => "warning",
        _ => "neutral",
    }
}

/// `h3.text-2xs.font-medium.uppercase` — paint uppercase, keep the
/// textContent label on the semantic surface. text-2xs is 11px/16px.
/// `fill_w` mirrors the web box: a standalone `h3` stretches to the
/// section width, while one inside a `justify-between` header row
/// shrink-wraps its text.
fn section_heading(ui: &mut Ui<'_>, label: &str, fill_w: bool, cx: &MountCx) {
    surface(ui, Role::Heading, label, fill_w, false, |ui| {
        ui.column().h(16.0).children(|ui| {
            drop(
                ui.text(label.to_uppercase())
                    .text_size(11.0)
                    .font_medium()
                    .text_color(cx.tokens.muted_foreground),
            );
        });
    });
}

/// Same heading but the web source wraps part of the label in a
/// `normal-case` span (Bindings). Paint the uppercase head and the
/// normal-case tail as two runs; the semantic label stays the full
/// textContent. Always a standalone (fill-width) heading.
fn section_heading_mixed(ui: &mut Ui<'_>, head: &str, tail: &str, label: &str, cx: &MountCx) {
    surface(ui, Role::Heading, label, true, false, |ui| {
        ui.row().h(16.0).items_center().children(|ui| {
            drop(
                ui.text(format!("{} ", head.to_uppercase()))
                    .text_size(11.0)
                    .font_medium()
                    .text_color(cx.tokens.muted_foreground),
            );
            drop(
                ui.text(tail.to_string())
                    .text_size(11.0)
                    .text_color(cx.tokens.muted_foreground),
            );
        });
    });
}

fn card(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    let border = cx.tokens.border.alpha(0.6);
    ui.column()
        .w_fill()
        .gap(2.0)
        .rounded(6.0)
        .border(1.0, border)
        .px(8.0)
        .py(6.0)
        .children(|ui| build(ui, cx));
}

/// Lucide glyph on a square canvas — counts one `icon` asset like the
/// web leg's `svg.lucide` bucket. 14px inside `size="xs"` buttons.
fn glyph(ui: &mut Ui<'_>, name: IconName, size: f32, cx: &mut MountCx) {
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    let color = cx.tokens.foreground;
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

/// `<Button size="xs" variant="ghost">` with a lucide glyph —
/// hand-rolled from the same size/variant tables because
/// `button::render` cannot host a glyph child node (same approach as
/// the conversations search button).
fn ghost_xs_icon_button(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    icon: IconName,
    label: &str,
    disabled: bool,
) {
    let prev_icon = cx.in_button_icon;
    cx.in_button_icon = true;
    let spec = button::size_spec("xs");
    let look = button::variant_look("ghost", &cx.tokens, cx.dark);
    ui.stack().disabled(disabled).children(|ui| {
        let mut row = ui
            .row()
            .h(spec.h)
            .px(spec.px)
            .gap(4.0)
            .rounded(4.0)
            .items_center()
            .justify_center();
        if let Some(bg) = look.bg {
            row = row.bg(bg);
        }
        if disabled {
            row = row.opacity(0.64);
        }
        row.children(|ui| {
            glyph(ui, icon, 14.0, cx);
            drop(
                ui.text(label.to_string())
                    .text_size(spec.font)
                    .text_color(look.fg)
                    .font_medium(),
            );
        });
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .rounded(4.0)
            .aria_role(Role::Button)
            .aria_label(label.to_string())
            .paint(|_| {});
    });

    cx.in_button_icon = prev_icon;
}

// ------------------------------------------------------------------
// sections
// ------------------------------------------------------------------

fn provider_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let Some(provider) = &cap.provider else {
        return;
    };
    ui.column().w_fill().gap(6.0).children(|ui| {
        // Header row: heading + probe button.
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                section_heading(ui, "Provider", false, cx);
                ghost_xs_icon_button(ui, cx, IconName::ShieldCheck, "Probe reachability", false);
            });
        card(ui, cx, |ui, cx| {
            ui.column().w_fill().gap(2.0).children(|ui| {
                // Row 1: name + domain (flex-1) + project-id badge.
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .h(16.0)
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        muted_text(ui, provider.name.as_deref().unwrap_or("provider"), cx);
                        ui.row()
                            .min_w(0.0)
                            .w(Sizing::FILL)
                            .overflow_hidden()
                            .children(|ui| {
                                mono_text(ui, provider.domain.as_deref().unwrap_or("—"), cx);
                            });
                        status_badge(
                            ui,
                            if provider.project_id_configured {
                                "ok"
                            } else {
                                "warning"
                            },
                            if provider.project_id_configured {
                                "project id set"
                            } else {
                                "no project id"
                            },
                            cx,
                        );
                    });
                // Row 2: cli bin + availability badge + version + detail.
                if let Some(cli) = &provider.cli {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .h(16.0)
                        .flex_wrap()
                        .items_center()
                        .gap_x(12.0)
                        .gap_y(2.0)
                        .children(|ui| {
                            ui.row().items_center().gap(4.0).children(|ui| {
                                muted_text(
                                    ui,
                                    &format!("cli {} ", cli.bin.as_deref().unwrap_or("?")),
                                    cx,
                                );
                                status_badge(
                                    ui,
                                    if cli.available { "ok" } else { "error" },
                                    if cli.available {
                                        "available"
                                    } else {
                                        "missing"
                                    },
                                    cx,
                                );
                            });
                            if let Some(v) = &cli.version {
                                muted_text(ui, v, cx);
                            }
                            if let Some(d) = &cli.detail {
                                muted_text(ui, d, cx);
                            }
                        });
                }
                // Row 3: reachability label + status badge + detail +
                // "(last capability report)" — the probe is
                // interaction-layer, so the static leg always shows
                // the capability-report suffix.
                if let Some(reach) = &provider.reachability {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .h(16.0)
                        .items_center()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().children(|ui| {
                                muted_text(ui, "reachability", cx);
                            });
                            status_badge(ui, resolve_status(&reach.status), &reach.status, cx);
                            if let Some(d) = &reach.detail {
                                muted_text(ui, d, cx);
                            }
                            muted_text(ui, "(last capability report)", cx);
                        });
                }
            });
        });
    });
}

fn binding_row(ui: &mut Ui<'_>, binding: &Binding, cx: &mut MountCx) {
    // `<button aria-pressed={false}>` — one role=button surface whose
    // label is the concatenated textContent (name + env + optional
    // "project {id}" + ref, no separators — same as the web leg).
    let mut label = binding.name.clone();
    label.push_str(binding.env.as_deref().unwrap_or("—"));
    if let Some(pid) = &binding.project_id {
        label.push_str(&format!("project {pid}"));
    }
    label.push_str(binding.refr.as_deref().unwrap_or("—"));
    let border = cx.tokens.border.alpha(0.6);
    ui.column()
        .w_fill()
        .rounded(6.0)
        .border(1.0, border)
        .children(|ui| {
            surface(ui, Role::Button, &label, true, false, |ui| {
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .gap(2.0)
                    .px(8.0)
                    .py(6.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .h(16.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                muted_text(ui, &binding.name, cx);
                                ui.row()
                                    .min_w(0.0)
                                    .w(Sizing::FILL)
                                    .overflow_hidden()
                                    .children(|ui| {
                                        mono_text(ui, binding.env.as_deref().unwrap_or("—"), cx);
                                    });
                                if let Some(pid) = &binding.project_id {
                                    ui.row().children(|ui| {
                                        muted_text(ui, &format!("project {pid}"), cx);
                                    });
                                }
                            });
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .h(16.0)
                            .overflow_hidden()
                            .children(|ui| {
                                muted_text(ui, binding.refr.as_deref().unwrap_or("—"), cx);
                            });
                    });
            });
        });
}

fn invalid_binding_card(ui: &mut Ui<'_>, invalid: &InvalidBinding, cx: &mut MountCx) {
    let border = cx.tokens.destructive.alpha(0.4);
    ui.column()
        .w_fill()
        .gap(2.0)
        .rounded(6.0)
        .border(1.0, border)
        .px(8.0)
        .py(6.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .h(16.0)
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    status_badge(ui, "error", &invalid.name, cx);
                    drop(
                        ui.text("invalid binding".to_string())
                            .text_size(11.0)
                            .text_color(cx.tokens.destructive),
                    );
                });
            if let Some(e) = &invalid.error {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    muted_text(ui, e, cx);
                });
            }
        });
}

fn bindings_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    ui.column().w_fill().gap(6.0).children(|ui| {
        // `Bindings` + `normal-case` suffix span — full textContent is
        // the semantic label.
        section_heading_mixed(
            ui,
            "Bindings",
            "(metadata only — select rows for resolve / inject / run)",
            "Bindings (metadata only — select rows for resolve / inject / run)",
            cx,
        );
        if cap.bindings.is_empty() && cap.invalid_bindings.is_empty() {
            prose_line(ui, "no bindings declared in config.json on this host", cx);
            return;
        }
        ui.column().w_fill().gap(4.0).children(|ui| {
            for binding in &cap.bindings {
                binding_row(ui, binding, cx);
            }
            for invalid in &cap.invalid_bindings {
                invalid_binding_card(ui, invalid, cx);
            }
        });
    });
}

fn resolve_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if !has_command(cap, "resolve") {
        return;
    }
    ui.column().w_fill().gap(6.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                section_heading(ui, "Resolve preview", false, cx);
                // Disabled: `selectedNames` is empty in the static
                // leg (selection is interaction-layer).
                ghost_xs_icon_button(ui, cx, IconName::Play, "Preview resolve", true);
            });
        prose_line(
            ui,
            "metadata-only check — the contract has no value-returning command; statuses only",
            cx,
        );
        // Resolve report rows require a selection + plugin call —
        // interaction-layer, recorded as diff.
    });
}

fn mutations_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let can_run = supports_mutation(cap, "run");
    let can_inject = supports_mutation(cap, "inject");
    if !can_run && !can_inject {
        return;
    }
    // `selected` starts empty — the forms are interaction-layer.
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Mutations", true, cx);
        prose_line(
            ui,
            "select at least one binding above to enable inject / run",
            cx,
        );
    });
}

fn warnings_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if cap.config_warnings.is_empty() {
        return;
    }
    ui.column().w_fill().gap(4.0).children(|ui| {
        section_heading(ui, "Config warnings", true, cx);
        for warning in &cap.config_warnings {
            ui.row().w_fill().h(16.0).items_center().children(|ui| {
                drop(
                    ui.text(warning.clone())
                        .text_size(11.0)
                        .text_color(cx.tokens.warning),
                );
            });
        }
    });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let status_kind = prop_str(props, "status").unwrap_or("ready");
    let cap: Option<Cap> = jget(props, "capability")
        .filter(|c| !c.is_null())
        .map(parse_cap);

    // `overflow-y-auto p-3` scroll container (p-3 = 12px).
    ui.column().w_fill().p(12.0).children(|ui| {
        // Header: description + Refresh button.
        ui.row()
            .w_fill()
            .items_start()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.column()
                    .min_w(0.0)
                    .w(Sizing::FILL)
                    // Web `<p class="text-2xs">` wraps to two lines at
                    // the panel width; with CTLine-parity advances and
                    // exact-width wrapping the text does the same here.
                    .children(|ui| {
                        muted_text(
                            ui,
                            "Secret bindings from the rebuildup.secrets plugin — declared env names resolved against Infisical and injected into child processes or new herdr surfaces. Secret values are never displayed, logged, or placed in argv (ADR-0027); resolve reports statuses only.",
                            cx,
                        );
                    });
                button::render(
                    ui,
                    &json!({ "size": "xs", "variant": "ghost", "aria-label": "Refresh secrets" }),
                    &[icon_node(), text_node("Refresh")],
                    cx,
                );
            });

        // Status lines.
        if status_kind == "unavailable" {
            let reason = prop_str(props, "unavailableReason").unwrap_or("not_installed");
            let label = match reason {
                "not_installed" => "secrets plugin not installed",
                "disabled" => "secrets plugin disabled",
                "incompatible" => "secrets contract incompatible",
                "unreachable" => "secrets host unreachable",
                _ => "secrets unavailable",
            };
            let detail = prop_str(props, "unavailableDetail").unwrap_or("");
            let mut line = label.to_string();
            if !detail.is_empty() {
                line.push_str(" — ");
                line.push_str(detail);
            }
            if cap.is_some() {
                line.push_str(" (showing last known capability)");
            }
            ui.column()
                .w_fill()
                .items_center()
                .py(16.0)
                .children(|ui| {
                    text(ui, &line, 12.0, t.muted_foreground);
                });
        }
        if let Some(err) = prop_str(props, "capabilityError") {
            if !err.is_empty() {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    text(
                        ui,
                        &format!("capability failed: {err}"),
                        11.0,
                        t.destructive,
                    );
                });
            }
        }

        // Content (`mt-3 flex flex-col gap-4`).
        if status_kind == "ready" || cap.is_some() {
            match &cap {
                Some(c) => {
                    ui.column()
                        .w_fill()
                        .pt(12.0)
                        .gap(16.0)
                        .children(|ui| {
                            provider_section(ui, c, cx);
                            bindings_section(ui, c, cx);
                            resolve_section(ui, c, cx);
                            mutations_section(ui, c, cx);
                            warnings_section(ui, c, cx);
                            let mut footer = format!("contract {}", c.contract);
                            footer.push_str(&format!(
                                " · plugin {} v{}",
                                c.plugin.as_deref().unwrap_or("rebuildup.secrets"),
                                if c.version.is_empty() { "?" } else { &c.version }
                            ));
                            // `generatedAt` formats via `toLocaleString`
                            // on the web leg — locale-bound, so the raw
                            // ISO is rendered here and the formatting
                            // diff is recorded.
                            if let Some(g) = &c.generated_at {
                                footer.push_str(&format!(" · reported {g}"));
                            }
                            prose_line(ui, &footer, cx);
                        });
                }
                None => {
                    ui.column()
                        .w_fill()
                        .items_center()
                        .py(16.0)
                        .children(|ui| {
                            text(
                                ui,
                                "capability document unavailable on this host",
                                12.0,
                                t.muted_foreground,
                            );
                        });
                }
            }
        }
    });
}
