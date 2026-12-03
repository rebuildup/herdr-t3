//! Product terminal host (issue #1006, parent #940, slice D).
//!
//! Owns the live [`TerminalAttach`]s the composed shell mounts: one
//! attach per visible pane, created lazily on first render, fed by
//! [`BridgeHost::drain_terminal_inbound`], pumped into attach frames
//! through the `SessionHub` send path (`decode_client_frame` +
//! `handle_frame`, the same guard the GPUI `PaneLink::send` applies).
//!
//! Paint goes through `ui.custom(tag, ..)` elements whose tags this
//! host assigns; [`TerminalHost::paint`] is called from
//! `App::paint(tag, ..)` and forwards to `TerminalSurface::paint_frame`.
//! Input is routed per frame from `ui.input()`: pointer/wheel to the
//! pane under the pointer (cached paint rect, the documented one-frame
//! lag), keys/text only to the pane the user clicked into — app
//! shortcuts (`input.shortcuts`) are never forwarded.
//!
//! Known first-increment gaps (recorded for the #1006 evidence pass):
//! IME anchor/view requests are collected but not yet applied, pointer
//! capture has no `ui.grab` wiring, `HostRequest::Focus` only sets the
//! host-side focus flag, and surface colors do not yet follow the
//! active theme.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpui::{FontKind, FontSet, Frame, Rect, Response, Ui};
use herdr_bridge::egress::ScrollInfo;
use protocol_codec::decode_client_frame;
use serde_json::Value;
use terminal_render::TextMetrics;
use terminal_surface::{HostScrollInfo, MeasureInput, SurfaceRect};

use crate::bridge_host::{BridgeHost, TerminalInbound};
use crate::terminal::attach::{session_options, AttachChannel, AttachProbes, TerminalAttach};
use crate::terminal::metrics::CpuiTextMetrics;
use crate::terminal::surface::{HostRequest, SurfaceConfig, TerminalSurface};

/// One mounted pane's attach, plus the view-side bookkeeping the
/// framework-free [`TerminalAttach`] deliberately leaves to the host.
struct Mounted {
    attach: TerminalAttach,
    /// `ui.custom` tag → key reverse lookup lives on the host.
    tag: u32,
    /// Last painted interior rect (window coordinates) — `feed_pointer`
    /// and `measure_host` consume it with the documented one-frame lag.
    rect: Option<Rect>,
    /// Painted size last fed to `measure_host` — re-measure only on
    /// change (the `measure_host_if_changed` role the GPUI leg has).
    measured: Option<(f64, f64, f64)>,
    /// Pointer was inside `rect` last frame — drives leave synthesis.
    pointer_inside: bool,
}

/// The product terminal registry. Single-owner state like the rest of
/// the shell: `ProductApp` calls [`Self::frame`] once per `ui()` pass
/// and [`Self::paint`] from `App::paint`.
pub struct TerminalHost {
    mounts: HashMap<String, Mounted>,
    /// pane key → custom tag for this frame's elements.
    tags: HashMap<u32, String>,
    next_tag: u32,
    /// Pane keys rendered this frame — anything absent gets
    /// `unsubscribe_terminal` (demand-driven delivery, issue #572).
    seen: HashSet<String>,
    fonts: FontSet,
    /// Selection commits waiting for `ui.copy_text` — the clipboard
    /// sink cannot touch `Ui` from inside the attach, so it queues.
    pending_clipboard: Arc<Mutex<Vec<String>>>,
    /// Host-side focused pane (click-to-focus); `None` = no terminal
    /// owns keys this frame.
    focused: Option<String>,
    /// Set by the app each frame: an overlay (command palette) or a
    /// matched app chord owns the keyboard, so terminal surfaces get
    /// no `feed_input` this frame. Every keystroke lands in
    /// `input.shortcuts`, so chord detection — not stream emptiness —
    /// is the correct gate (issue #1006 input slice).
    pub suppress_input: bool,
    /// Device pixel ratio learned from `Frame::scale()` in paint —
    /// `Ui` does not expose it during layout.
    dpr: f64,
    /// Font metrics for `measure_host` advance/line-height probes —
    /// built lazily on first mount.
    metrics: Option<CpuiTextMetrics>,
    advance_probe: Option<(f64, f64)>,
    /// HostRequests collected from the last pump round, for the
    /// diagnostics pass — IME/pointer-capture wiring lands with the
    /// input slice of #1006.
    pub pending_requests: Vec<(String, HostRequest)>,
    started: Instant,
}

fn key(machine: &str, pane_id: &str) -> String {
    format!("{machine}\u{1f}{pane_id}")
}

impl TerminalHost {
    pub fn new(fonts: FontSet) -> Self {
        Self {
            mounts: HashMap::new(),
            tags: HashMap::new(),
            next_tag: 1,
            seen: HashSet::new(),
            fonts,
            pending_clipboard: Arc::new(Mutex::new(Vec::new())),
            focused: None,
            suppress_input: false,
            dpr: 1.0,
            metrics: None,
            advance_probe: None,
            pending_requests: Vec::new(),
            started: Instant::now(),
        }
    }

    /// Pane key for `(machine, pane_id)` — shared with the shell's
    /// mount/focus bookkeeping.
    pub fn pane_key(machine: &str, pane_id: &str) -> String {
        key(machine, pane_id)
    }

    pub fn is_dead(&self, pane_key: &str) -> bool {
        self.mounts
            .get(pane_key)
            .map(|m| m.attach.dead.is_some())
            .unwrap_or(false)
    }

    pub fn dead_reason(&self, pane_key: &str) -> Option<String> {
        self.mounts.get(pane_key).and_then(|m| m.attach.dead.clone())
    }

    /// The custom-element tag for a pane mount, assigning one on first
    /// use. Called while rendering the pane interior.
    pub fn tag_for(&mut self, pane_key: &str) -> u32 {
        if let Some(m) = self.mounts.get(pane_key) {
            return m.tag;
        }
        let tag = self.next_tag;
        self.next_tag += 1;
        tag
    }

    /// Register this frame's element for `pane_key` and return the tag
    /// `ui.custom` should carry. Also records the element's paint rect
    /// for measure/input once layout resolves — call
    /// [`Self::note_rect`] with the `Response::rect()`.
    pub fn mount_element(&mut self, ui: &mut Ui<'_>, pane_key: &str) -> Response {
        let tag = self.tag_for(pane_key);
        self.seen.insert(pane_key.to_string());
        let response = ui.custom(tag, cpui::Sizing::FILL, cpui::Sizing::FILL, cpui::CustomOptions::new().opaque());
        self.tags.insert(tag, pane_key.to_string());
        if let Some(m) = self.mounts.get_mut(pane_key) {
            m.tag = tag;
        }
        response
    }

    /// Lazily build the standalone font system and derive the
    /// `measure_host` advance / line-height probes from the same
    /// `FontSet` the app registered (the `CpuiTextMetrics` contract).
    fn font_probes(&mut self) -> (f64, f64) {
        if self.advance_probe.is_none() {
            if self.metrics.is_none() {
                self.metrics = CpuiTextMetrics::new(&self.fonts, FontKind::Mono).ok();
            }
            let spec = "12px mono".to_string();
            let advance = self
                .metrics
                .as_ref()
                .map(|m| {
                    let w = m.measure("0123456789abcdef", &spec);
                    if w > 0.0 { w / 16.0 } else { 7.2 }
                })
                .unwrap_or(7.2);
            let probe = self
                .metrics
                .as_ref()
                .map(|m| {
                    let (a, d) = m.font_box(12.0, "mono");
                    let lh = if d < 0.0 { a - d } else { a + d };
                    if lh > 0.0 { lh } else { 14.4 }
                })
                .unwrap_or(14.4);
            self.advance_probe = Some((advance, probe));
        }
        self.advance_probe.unwrap()
    }

    /// Create the attach for a pane that entered the visible set.
    /// Mirrors `AppView::mount_terminal`: hub send path, operator /
    /// writable probes, scroll seed, clipboard + operator-intent
    /// closures.
    pub fn ensure(&mut self, bridge: &BridgeHost, machine: &str, pane_id: &str) {
        let pane_key = key(machine, pane_id);
        if self.mounts.contains_key(&pane_key) || pane_id.is_empty() {
            return;
        }
        let hub = bridge.hub();
        let m = machine.to_string();
        let p = pane_id.to_string();

        // Frames carry their `machine` field; the hub routes them to
        // the owning session — `handleFrame` parity with the GPUI
        // `PaneLink::send` path.
        let send_hub = Arc::clone(&hub);
        let send = Arc::new(move |frame: Value| {
            if let Ok(decoded) = decode_client_frame(&frame) {
                send_hub.handle_frame(&decoded);
            }
        });
        let probes = AttachProbes {
            writable: {
                let hub = Arc::clone(&hub);
                let m = m.clone();
                let p = p.clone();
                Arc::new(move || hub.pane_writable(&m, &p))
            },
            operator: {
                let hub = Arc::clone(&hub);
                let m = m.clone();
                let p = p.clone();
                Arc::new(move || hub.pane_is_operator(&m, &p))
            },
        };
        let channel = AttachChannel::new(m.clone(), p.clone(), send, probes);

        let (options, parts) = session_options(10_000);
        let surface = match TerminalSurface::new(options, SurfaceConfig::default(), &self.fonts, FontKind::Mono) {
            Ok(s) => s,
            Err(_) => return,
        };
        let (offset, max) = bridge.pane_scroll(machine, pane_id).unwrap_or((0, 0));
        let scroll = ScrollInfo { offset, max };
        let clip_queue = Arc::clone(&self.pending_clipboard);
        let write_clipboard = Some(Rc::new(move |text: String| {
            clip_queue.lock().unwrap().push(text);
        }) as Rc<dyn Fn(String)>);
        let intent_hub = Arc::clone(&hub);
        let intent_machine = m.clone();
        let intent_pane = p.clone();
        let operator_intent = Some(Arc::new(move || {
            intent_hub.operator_intent(&intent_machine, &intent_pane);
        }) as Arc<dyn Fn() + Send + Sync>);

        let attach = TerminalAttach::new(
            surface,
            channel,
            scroll,
            parts.replies,
            write_clipboard,
            operator_intent,
        );
        let tag = self.next_tag;
        self.next_tag += 1;
        self.mounts.insert(
            pane_key.clone(),
            Mounted {
                attach,
                tag,
                rect: None,
                measured: None,
                pointer_inside: false,
            },
        );
        self.tags.insert(tag, pane_key);
    }

    /// Per-frame host pass — call once per `ui()` after the shell has
    /// rendered (mounts exist, rects are fresh):
    /// 1. drain bridge terminal inbound → feed the matching attach,
    /// 2. unsubscribe mounts that left the visible set,
    /// 3. subscribe newly visible mounts,
    /// 4. feed pointer/keys to the relevant surfaces,
    /// 5. `sync` + `tick_frame` + `pump` every mount,
    /// 6. flush the clipboard queue through `ui.copy_text`.
    pub fn frame(&mut self, ui: &mut Ui<'_>, bridge: &mut BridgeHost) {
        let now_ms = self.started.elapsed().as_secs_f64() * 1000.0;

        // 1. inbound server frames
        for inbound in bridge.drain_terminal_inbound() {
            let (machine, pane_id) = match &inbound {
                TerminalInbound::Data { machine, pane_id, .. }
                | TerminalInbound::MouseCapture { machine, pane_id, .. }
                | TerminalInbound::ScrollChanged { machine, pane_id, .. }
                | TerminalInbound::Closed { machine, pane_id, .. } => (machine, pane_id),
            };
            let pane_key = key(machine, pane_id);
            let Some(m) = self.mounts.get_mut(&pane_key) else {
                continue;
            };
            match inbound {
                TerminalInbound::Data { bytes, .. } => {
                    let _ = m.attach.feed_data(&bytes);
                }
                TerminalInbound::MouseCapture { enabled, .. } => {
                    let _ = m.attach.feed_mouse_capture(enabled);
                }
                TerminalInbound::ScrollChanged {
                    offset,
                    max,
                    viewport_rows,
                    ..
                } => {
                    m.attach.set_scroll(ScrollInfo { offset, max });
                    let rows = if viewport_rows > 0 {
                        viewport_rows as i64
                    } else {
                        m.attach
                            .surface
                            .metrics()
                            .map(|s| i64::from(s.rows))
                            .unwrap_or(0)
                    };
                    if rows > 0 {
                        let _ = m.attach.feed_host_scroll(HostScrollInfo {
                            offset_from_bottom: offset,
                            max_offset_from_bottom: max,
                            viewport_rows: rows,
                        });
                    }
                }
                TerminalInbound::Closed { reason, .. } => {
                    m.attach.feed_closed(Some(reason));
                }
            }
        }

        // 2/3. demand-driven subscribe lifecycle
        let visible: HashSet<String> = self.seen.iter().cloned().collect();
        for (pane_key, m) in self.mounts.iter_mut() {
            if visible.contains(pane_key) {
                m.attach.subscribe();
            } else {
                m.attach.unsubscribe();
            }
        }
        self.seen.clear();

        // 4. input routing — pointer to hovered mounts, keys to focus
        let input = ui.input();
        let pointer = if self.suppress_input {
            // An overlay (palette) or app chord owns input this frame:
            // the scrim still reports hover geometrically, but the
            // terminal must not see pointer/scroll/keys behind it.
            None
        } else {
            input.pointer.map(|(x, y)| (f64::from(x), f64::from(y)))
        };
        let mut hovered_key: Option<String> = None;
        for (pane_key, m) in self.mounts.iter_mut() {
            let Some(rect) = m.rect else { continue };
            let surface_rect = SurfaceRect {
                left: f64::from(rect.x),
                top: f64::from(rect.y),
            };
            let inside = pointer.is_some_and(|(x, y)| {
                x >= f64::from(rect.x)
                    && x < f64::from(rect.x + rect.w)
                    && y >= f64::from(rect.y)
                    && y < f64::from(rect.y + rect.h)
            });
            if inside {
                hovered_key = Some(pane_key.clone());
                if !m.pointer_inside {
                    m.pointer_inside = true;
                }
                let _ = m.attach.surface.feed_pointer(&input, surface_rect);
            } else if m.pointer_inside {
                m.pointer_inside = false;
                let _ = m.attach.surface.pointer_leave();
            }
        }
        if let Some(focused) = self.focused.clone() {
            // App overlays/chords own the keyboard this frame — the
            // surface still sees pointer/scroll, just no keys/text.
            if !self.suppress_input {
                if let Some(m) = self.mounts.get_mut(&focused) {
                    let _ = m.attach.surface.feed_input(input);
                }
            }
        }

        // 5. per-mount pump
        self.pending_requests.clear();
        let mut repaint = false;
        for (pane_key, m) in self.mounts.iter_mut() {
            m.attach.sync();
            let _ = m.attach.surface.tick_frame(now_ms);
            let pump = m.attach.pump();
            repaint |= pump.repaint || pump.blink_arm_ms.is_some();
            for req in pump.requests {
                if matches!(req, HostRequest::Focus) {
                    self.focused = Some(pane_key.clone());
                }
                self.pending_requests.push((pane_key.clone(), req));
            }
        }
        if repaint {
            ui.request_repaint();
        }

        // 6. clipboard drain
        let texts: Vec<String> = std::mem::take(&mut *self.pending_clipboard.lock().unwrap());
        for text in texts {
            ui.copy_text(text);
        }
        let _ = hovered_key;
    }

    /// Click-to-focus + bridge focus for a pane cell.
    pub fn activate(&mut self, bridge: &BridgeHost, machine: &str, pane_id: &str) {
        let pane_key = key(machine, pane_id);
        self.focused = Some(pane_key);
        bridge.focus_pane(machine, pane_id);
    }

    /// `App::paint(tag, ..)` entry — forward to the mounted surface.
    pub fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        self.dpr = f64::from(frame.scale());
        let Some(pane_key) = self.tags.get(&tag).cloned() else {
            return;
        };
        // Probes before the mounts borrow — `font_probes` needs &mut self.
        let probes = self.font_probes();
        let Some(m) = self.mounts.get_mut(&pane_key) else {
            return;
        };
        // The painted rect is the authoritative surface bounds — cache
        // it for `feed_pointer`/`measure_host` (the documented
        // one-frame lag) and re-measure on size/dpr change.
        m.rect = Some(rect);
        let w = f64::from(rect.w);
        let h = f64::from(rect.h);
        let dpr = self.dpr;
        if m.measured != Some((w, h, dpr)) {
            m.measured = Some((w, h, dpr));
            let (advance, probe) = probes;
            let _ = m.attach.surface.measure_host(MeasureInput {
                host_width: w,
                host_height: h,
                advance,
                probe_line_height: probe,
                dpr,
            });
        }
        let base = (rect.x, rect.y);
        let cell_h = m
            .attach
            .surface
            .metrics()
            .map(|s| s.cell_h)
            .unwrap_or(14.4);
        let _ = m.attach.surface.paint_frame(frame, base, cell_h);
    }
}
