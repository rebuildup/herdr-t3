//! Product application shell root (issue #1003/#1004, parent #940).
//!
//! `ProductApp` is the `cpui::App` the `hoxay-cpui` binary drives: one
//! native window hosting the hoxay shell skeleton. This slice owns the
//! entry/window lifecycle, theme application, the startup marks and the
//! shell router (`router.rs`, port of `src/shell/router.ts`); the
//! herdr-bridge connection lands in #1005 and real shell composition in
//! #1006.
//!
//! The skeleton is honest about what exists: it renders the app-shell
//! frame (topbar + sidebar + main) with empty states, never fixture
//! data (#940 condition).

use cpui::{App, Frame, Rect, Ui};

use crate::router::{Router, ShellRoute};

/// The product root view. Owns shell state that later slices populate:
/// `router` (#1004, live), bridge-driven stores (#1005), composed
/// surfaces (#1006).
pub struct ProductApp {
    router: Router,
    /// Shell composition state (#1006) — sidebar machine pick.
    shell: crate::shell::ShellView,
    /// Live terminal mounts (#1006) — one `TerminalAttach` per visible
    /// pane, painted through `App::paint` on host-assigned tags.
    terminals: crate::terminal_host::TerminalHost,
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
        let route_hash = self.router.current_hash().to_string();
        let theme = ui.theme();
        let bridge = self.bridge.as_mut();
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
                        ui.text(route_hash)
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    });

                // Body: composed shell (#1006) — sidebar + canvas driven
                // by live bridge snapshots once the host is up; honest
                // empty states before the first snapshot lands.
                match bridge {
                    Some(bridge) => {
                        let _ = machines;
                        self.shell.ui(ui, bridge, &mut self.router, &mut self.terminals);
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
    }
}
