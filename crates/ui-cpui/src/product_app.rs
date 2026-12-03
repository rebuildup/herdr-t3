//! Product application shell root (issue #1003, parent #940).
//!
//! `ProductApp` is the `cpui::App` the `hoxay-cpui` binary drives: one
//! native window hosting the hoxay shell skeleton. This slice owns the
//! entry/window lifecycle, theme application and the startup marks;
//! the hash router and selection stores land in #1004, the herdr-bridge
//! connection in #1005, and real shell composition in #1006.
//!
//! The skeleton is honest about what exists: it renders the app-shell
//! frame (topbar + sidebar + main) with empty states, never fixture
//! data (#940 condition).

use cpui::{App, Ui};

/// Shell route state — the value space `src/shell/router.ts` parses
/// into. The full hash router (entries stack, hashchange emit,
/// `noteNavigate`) is #1004; this slice only carries the state slot so
/// later slices have a stable type to drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellRoute {
    /// `#/w/<machine>/<workspaceId>`; `machine: None` is the local
    /// machine (legacy single-segment `#/w/<workspaceId>` and `#/`).
    Workspace {
        machine: Option<String>,
        workspace_id: Option<String>,
    },
    /// `#/settings/<section>`.
    Settings { section: Option<String> },
}

impl Default for ShellRoute {
    fn default() -> Self {
        ShellRoute::Workspace {
            machine: None,
            workspace_id: None,
        }
    }
}

impl ShellRoute {
    /// Hash-path rendering for diagnostics — mirrors the Electron
    /// route's canonical `#/w/...` / `#/settings/...` forms.
    pub fn hash(&self) -> String {
        match self {
            ShellRoute::Workspace {
                machine,
                workspace_id,
            } => match (machine, workspace_id) {
                (Some(machine), Some(workspace_id)) => {
                    format!("#/w/{}/{}", machine, workspace_id)
                }
                (_, Some(workspace_id)) => format!("#/w/{}", workspace_id),
                _ => "#/".to_string(),
            },
            ShellRoute::Settings { section } => match section {
                Some(section) => format!("#/settings/{}", section),
                None => "#/settings".to_string(),
            },
        }
    }
}

/// The product root view. Owns shell state that later slices populate:
/// `route` (#1004), bridge-driven stores (#1005), composed surfaces
/// (#1006).
pub struct ProductApp {
    route: ShellRoute,
    first_frame: bool,
}

impl ProductApp {
    pub fn new() -> Self {
        ProductApp {
            route: ShellRoute::default(),
            first_frame: false,
        }
    }

    /// Current shell route — read-only until #1004 wires navigation.
    pub fn route(&self) -> &ShellRoute {
        &self.route
    }
}

impl Default for ProductApp {
    fn default() -> Self {
        Self::new()
    }
}

impl App for ProductApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if !self.first_frame {
            self.first_frame = true;
            crate::startup::mark("view.firstFrame");
        }
        let theme = ui.theme();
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
                        ui.text(self.route.hash())
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    });

                // Body: sidebar + main canvas.
                ui.row().w_fill().h_fill().children(|ui| {
                    ui.column()
                        .w(256.0)
                        .h_fill()
                        .p(12.0)
                        .gap(8.0)
                        .bg(theme.surface)
                        .children(|ui| {
                            ui.text("Machines")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                            ui.text("No machines connected")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                        });

                    ui.column()
                        .w_fill()
                        .h_fill()
                        .p(24.0)
                        .gap(12.0)
                        .children(|ui| {
                            ui.heading("Workspace");
                            ui.text(
                                "The herdr bridge connection lands in #1005; \
                                 shell composition in #1006.",
                            )
                            .muted();
                        });
                });
            });
    }
}
