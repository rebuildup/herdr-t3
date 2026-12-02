# cpui-render 0.1.2 local patch (hoxay #939 / #908 CPUI migration)

Vendored crates.io cpui-render 0.1.2 (Apache-2.0, LICENSE and NOTICE
included), selected via `[patch.crates-io]` to add size-dependent
optical-size (`opsz`) variation support.

## What changed

`Face::coords_for(size)` and `Face::opsz_coord(size)` in
`src/text/font/face.rs`: the face's normalized variation coordinates
with the `opsz` axis pinned to the render size, and just the `opsz`
coordinate for cache keys. `opsz` normalization goes through swash's
`Variation::normalize`, so the font's `avar` remapping is honored (SF
Pro's `avar` is non-linear in the 17–28 range our UI text occupies).
The normalizer owns an `Arc` clone of the font data and rebuilds the
`FontRef` per call; `Face` stays self-contained with no borrowed
lifetimes.

Call sites:

- `src/text/line.rs` — `shape_clusters` gained an `opsz_size` parameter
  separate from the scaler size. Complex-script fragments shape at the
  real pixel size, so `opsz_size == size`. `WordCache::get` shapes
  left-to-right words in font units at scaler size 0 (advances scale
  linearly by `size/upem` at placement) but now passes the real render
  size as `opsz_size`, and mixes `face.opsz_coord(size)` into the cache
  key — words sharing an `opsz` coordinate share a shape, everything
  else is unchanged for fonts without `opsz`.
- `src/text/glyphs.rs` — font metrics, per-glyph advance cache, glyph
  rasterization scaler, emoji unit shaping.

## Why

CoreText — and therefore Chrome/Electron, the appearance reference —
sets `opsz` from the rendered size. Variable fonts such as SF Pro draw
optically smaller (wider tracking, sturdier stems) below their default
`opsz` (28 for SFNS). swash leaves `opsz` at the font default, so CPUI
text measured ~10–15% narrower than the Web leg on shrink-wrap text.
That gap drove most `geometry` FAILs across the story suite (tracked as
`theme-tokens.font-metrics`, #936). With this patch, measured advances
match a CoreText `CTLine` measurement of the same font within ~1–2%;
the residual is the `trak` tracking table, which neither swash nor this
patch applies.

Sites intentionally left on `face.coords` (font default `opsz`):
size-independent unit-space ratios and classifications —
`squeeze.rs` blank-half detection (6% slack absorbs the difference),
`ligature.rs` glyph-ID comparison, `font.rs` italic advance ratio,
`line.rs` units-per-em, `outline.rs` em-space synthetic bold/italic
cache. These have no render size in scope; the residual error is well
inside their existing tolerances.

## Caveats

- `opsz` is fed the same `size` value the scaler uses (pixels). A
  CoreText cross-check (`CTLine` on SFNS.ttf) shows remaining deltas of
  ~1–2%, consistent with the unapplied `trak` table rather than a
  px→pt factor.
- `opsz_coord` rebuilds the swash `FontRef` and re-reads `fvar`/`avar`
  per call; it runs once per shaped word per frame. Measured cost on
  `surfaces.textgen` ready-full is ~2.1 ms/frame (budget 3.0), up from
  ~1.7 ms — acceptable, but a per-face normalized-coord cache is the
  optimization if it grows.
- Named instances keep their other axes; only `opsz` follows the render
  size, matching CoreText behavior.

Manifest note: the published crate ships no tests/examples; the
vendored `Cargo.toml` only gained an empty `[workspace]` table so the
crate is not absorbed into the hoxay workspace. `Cargo.toml.orig` keeps
the published manifest.

Upstream report: pending — file against
<https://github.com/DEEIX-AI/cpui> if this should ship upstream.
Remove this patch when upstream cpui-render applies `opsz` per render
size.
