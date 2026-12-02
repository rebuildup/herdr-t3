# cpui 0.1.2 local patch (hoxay #939 / #908 CPUI migration)

Vendored crates.io cpui 0.1.2 (Apache-2.0, LICENSE and NOTICE included),
selected via `[patch.crates-io]` to add one API:

`Ui::with_theme(theme, f)` in `src/ui.rs` — runs `f` with `theme` as the
current theme and restores the previous theme afterwards, **without**
marking the interface unsettled.

Why: `ui.text_input` reads control metrics, colors and radius from
`ui.ctx.theme` while its element is constructed (`Widget::show`). The
T3 `Input`/`Textarea` size rungs do not map onto cpui's three `Size`
slots, so `components/input.rs` scopes a per-instance theme clone per
widget. Routing that through `Ui::set_theme` calls
`Context::resolve_theme`, which sets `settle = true` on every theme
change — and because the scope is restored within the same build pass,
every pass ends unsettled and `Context::draw` rebuilds up to
`MAX_PASSES` (4) times per frame. Measured on `surfaces.textgen`
ready-full: ~9–25 ms/frame with `set_theme`, ~3 ms without.

`with_theme` swaps `ctx.theme` directly for the duration of the widget
construction only. `TextInput::show` captures everything it needs
(metrics via `control.font/padding/height`, colors, radius) into
`Style`/layout values while `f` runs, so layout and paint see the
restored app theme and the swap leaves no trace.

Manifest note: `[[example]]`/`[[test]]` target sections and
`[dev-dependencies]` were stripped from the vendored `Cargo.toml` (the
crate's own test suite is not part of this workspace), and an empty
`[workspace]` table was appended so the crate is not absorbed into the
hoxay workspace. `Cargo.toml.orig` keeps the published manifest.

Remove this patch when upstream cpui ships an equivalent scoped-theme
API (report: per-widget theme overrides that do not settle the frame).
