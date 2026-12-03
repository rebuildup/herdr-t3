//! Product application shell root (issue #1003/#1004, parent #940).
//!
//! `ProductApp` is the `cpui::App` the `hoxay-cpui` binary drives: one
//! native window hosting the hoxay shell. This slice owns the
//! entry/window lifecycle, theme application, the startup marks, the
//! shell router (`router.rs`, port of `src/shell/router.ts`), the
//! composed shell (`shell.rs`, #1006), live terminal mounts
//! (`terminal_host.rs`, #1006) and the command palette overlay
//! (`palette.rs`, #1006).
//!
//! Global chords follow `shortcuts.rs` (the ported `App.tsx` /
//! `AppShell.tsx` predicates): ⌘K toggles the palette, ⌘B toggles the
//! sidebar. Every keystroke lands in `input.shortcuts`, so app chords
//! are detected by predicate — and while the palette is open or a
//! chord matched, `TerminalHost::suppress_input` keeps keys/pointer
//! from leaking into the focused terminal.

use cpui::{App, Frame, Rect, Ui};

use crate::router::{Router, ShellRoute};

/// The product root view. Owns shell state that later slices populate:
/// `router` (#1004, live), bridge-driven stores (#1005), composed
/// surfaces (#1006).
pub struct ProductApp {
    router: Router,
    /// Shell composition state (#1006) — sidebar machine pick,
    /// sidebar visibility.
    shell: crate::shell::ShellView,
    /// Live terminal mounts (#1006) — one `TerminalAttach` per visible
    /// pane, painted through `App::paint` on host-assigned tags.
    terminals: crate::terminal_host::TerminalHost,
    /// Command palette overlay state (#1006).
    palette: crate::palette::PaletteState,
    /// herdr-bridge host — started lazily on the first frame so
    /// `bridge.hostStart` lands after `window.open` in the startup
    /// marks (issue #609 ordering).
    bridge: Option<crate::bridge_host::BridgeHost>,
    first_frame: bool,
}

impl ProductApp {
    pub fn new() -> Self {
        ProductApp {
            router: Router::new_default(),
            shell: crate::shell::ShellView::new(),
            terminals: crate::terminal_host::TerminalHost::new(cpui::FontSet::default()),
            palette: crate::palette::PaletteState::new(),
            bridge: None,
            first_frame: false,
        }
    }

    /// The shell router — actions call `navigate`; the view reads
    /// `route()`/`current_hash()` each frame.
    pub fn router(&self) -> &Router {
        &self.router
    }

    /// Mutable router access for navigation actions.
    pub fn router_mut(&mut self) -> &mut Router {
        &mut self.router
    }

    /// Current shell route.
    pub fn route(&self) -> &ShellRoute {
        self.router.route()
    }
}

impl Default for ProductApp {
    fn default() -> Self {
        Self::new()
    }
}

impl App for ProductApp {
    /// `ui.custom` paint dispatch — terminal surfaces paint here on
    /// their host-assigned tags (issue #1006).
    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.terminals.paint(tag, frame, rect);
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        if !self.first_frame {
            self.first_frame = true;
            crate::startup::mark("view.firstFrame");
        }
        if self.bridge.is_none() {
            self.bridge = Some(crate::bridge_host::BridgeHost::start());
        }
        let machines = self
            .bridge
            .as_mut()
            .map(|b| {
                b.poll();
                b.machines.len()
            })
            .unwrap_or(0);

        // ---- global input: chords + palette keystrokes ---------------
        // Snapshot the input fields so the `Ui` borrow ends before
        // render. `input.shortcuts` carries every key press with its
        // modifiers — chord predicates decide what the app owns.
        let (shortcuts, keys, text) = {
            let input = ui.input();
            (
                input.shortcuts.clone(),
                input.keys.clone(),
                input.text.clone(),
            )
        };
        let mut app_chord = false;
        for s in &shortcuts {
            if crate::shortcuts::palette_chord(s.key, &s.mods) {
                self.palette.toggle();
                app_chord = true;
            }
            if crate::shortcuts::sidebar_chord(s.key, &s.mods) {
                self.shell.toggle_sidebar();
                app_chord = true;
            }
            if let Some(direction) = crate::shortcuts::pane_focus_chord(s.key, &s.mods) {
                // WorkspaceCanvas.tsx capture-phase handler:
                // ⌘/Ctrl+Alt+Arrow → `pane.focus_direction` on the
                // focused pane. The DOM guard skips editable targets
                // and open overlays — the palette-open check is the
                // `[data-command-palette]` analogue here.
                if !self.palette.open {
                    if let Some(bridge) = self.bridge.as_ref() {
                        if let Some((machine, pane_id)) = self.shell.focused_pane(bridge) {
                            let _ = bridge.rpc(
                                &machine,
                                "pane.focus_direction",
                                serde_json::json!({
                                    "pane_id": pane_id,
                                    "direction": direction,
                                }),
                            );
                            app_chord = true;
                        }
                    }
                }
            }
            if crate::shortcuts::find_chord(s.key, &s.mods) {
                // The find chord belongs to the focused pane's
                // terminal find bar — suppressing keeps the chord out
                // of the pty like the Electron preventDefault; the
                // find UI itself is terminal-surface scope.
                app_chord = true;
            }
        }
        self.palette.handle_input(&keys, &text);
        self.terminals.suppress_input = self.palette.open || app_chord;

        let route_hash = self.router.current_hash().to_string();
        let theme = ui.theme();
        let mut bridge = self.bridge.as_mut();

        // Root stack: body first, palette overlay last so it paints
        // and hit-tests on top.
        ui.stack().fill().children(|ui| {
            ui.column()
                .fill()
                .bg(theme.background)
                .text_color(theme.foreground)
                .children(|ui| {
                    // Topbar — 52px per `docs/design/app-shell.md` §1.3.
                    ui.row()
                        .h(52.0)
                        .w_fill()
                        .px(16.0)
                        .items_center()
                        .justify_between()
                        .children(|ui| {
                            ui.row().gap(8.0).items_center().children(|ui| {
                                ui.heading("hoxay");
                                ui.text("CPUI candidate")
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                            });
                            ui.text(route_hash.clone())
                                .text_sm()
                                .text_color(theme.muted_foreground);
                        });

                    // Body: composed shell (#1006) — sidebar + canvas
                    // driven by live bridge snapshots once the host is
                    // up; honest empty states before the first snapshot.
                    match bridge.as_mut() {
                        Some(bridge) => {
                            let _ = machines;
                            self.shell.ui(
                                ui,
                                *bridge,
                                &mut self.router,
                                &mut self.terminals,
                            );
                        }
                        None => {
                            ui.row().w_fill().h_fill().p(24.0).children(|ui| {
                                ui.text("Starting bridge…")
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                            });
                        }
                    }
                });

            // Command palette overlay — actions come from the same
            // live snapshot the sidebar renders.
            if self.palette.open {
                if let Some(bridge) = bridge.as_mut() {
                    let machine = self.shell.machine().to_string();
                    let snapshot = bridge.snapshots.get(&machine);
                    let actions =
                        crate::palette::PaletteState::actions(&machine, snapshot);
                    crate::palette::palette_overlay(ui, &mut self.palette, &actions);
                }
            }
        });

        // Execute a picked palette action after render — navigate +
        // bridge call for routes, panel store for surfaces.
        if let Some(action) = self.palette.take_pending() {
            match &action.run {
                crate::palette::PaletteRun::Panel { surface } => {
                    if let Some(bridge) = self.bridge.as_mut() {
                        let machine = self.shell.machine().to_string();
                        let ws = bridge
                            .snapshots
                            .get(&machine)
                            .and_then(|s| s.focused_workspace_id.clone())
                            .unwrap_or_default();
                        let scope =
                            crate::right_panel::scope_key(&machine, &ws);
                        self.shell.panel.store.open_surface(&scope, surface.clone());
                        self.shell.panel.store.set_panel_open(&scope, true);
                    }
                }
                _ => {
                    if let Some(bridge) = self.bridge.as_mut() {
                        crate::palette::run_action(&action, bridge, &mut self.router);
                    }
                }
            }
        }
    }
}
