# Canvas — Skia 2D Rendering, Text Shaping, WebGL, and Web Audio

> **Language**: English | [简体中文](../zh-CN/architecture/canvas.md)

Chromia's graphics, typography, WebGL, and audio fingerprint engines live inside the `chromia` crate at `crates/chromia/src/canvas/` (dual-licensed under **AGPL-3.0-or-later** / Commercial OEM, root [`LICENSE`](../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md); upstream `browser_oxide` MIT/Apache-2.0 notices in [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md); all third-party rendering/shaping dependencies are permissive per `deny.toml`).

Modern anti-bot systems (Cloudflare Turnstile, DataDome, Akamai, CreepJS) render real Canvas 2D geometry and text, verify pixel values via `getImageData()` / `toDataURL()`, compare repeated renders for consistency, probe WebGL parameters/shaders, and hash `OfflineAudioContext` output. Chromia executes real CPU rendering and DSP rather than returning fake static hashes.

## Verified Dependency Stack (`crates/chromia/Cargo.toml`, `0.2.1`)

| Crate | Version | Role |
|---|---|---|
| `skia-safe` | `0.99` | CPU raster **Canvas 2D** rendering (`Surface::new_raster_direct`) — the same Skia engine Chrome uses (replaced earlier `tiny-skia` prototype) |
| `fontdb` | `0.23` | In-process font database loaded with bundled Liberation Sans/Serif/Mono, DejaVu Sans, and Noto Sans `.ttf` faces |
| `rustybuzz` | `0.20` | HarfBuzz-compatible text shaping producing positioned glyph runs (`ShapedRun`) |
| `swash` | `0.2` | Glyph outline rasterization (`GlyphBitmap`) and Chrome-compatible `TextMetrics` (replaced earlier `ab_glyph` stub) |
| `png` + `flate2` (`zlib-rs`) | `0.17` / `1` | Deterministic PNG encoding (`zlib-rs` backend pins exact PNG byte parity) |
| `image` | `0.25` (`png`, `jpeg`) | Image decoding for `drawImage` and canvas image helpers |
| `rustfft` | `6` | Band-limited Fourier synthesis for Web Audio `PeriodicWave` |
| `glow` *(optional feature `webgl-render`)* | `0.18` | Software OpenGL WebGL rendering via OSMesa FFI (`osmesa_ffi.rs`; off by default since OSMesa adds ~15 MB) |

## Module Layout (`0.2.1`)

```text
crates/chromia/src/canvas/
├── mod.rs              # Exports Canvas2D, Path2D, WebGLParams, AudioFingerprint, AudioParams, WaveType
├── canvas2d.rs         # Canvas2D state machine backed by skia-safe + deterministic pixel jitter
├── path.rs             # Path2D geometry builder
├── svg_path.rs         # SVG path data parser for Path2D(d)
├── text/
│   ├── mod.rs          # TextMetrics (12 spec fields), measure_text_metrics, rasterize_text
│   ├── font_shorthand.rs # CSS ctx.font shorthand parser (ParsedFont)
│   ├── font_database.rs  # FontDatabase family/OS fallback resolution
│   ├── shaper.rs       # rustybuzz shaping → ShapedRun
│   └── raster.rs       # swash glyph rasterizer → GlyphBitmap
├── fonts/              # Bundled Liberation Sans/Serif/Mono, DejaVuSans, NotoSans TTFs + licenses
├── webgl.rs            # WebGLParams GPU capability & parameter emulation (UNMASKED_VENDOR/RENDERER, limits)
├── webgl_render.rs     # #[cfg(feature = "webgl-render")] WebGLContext via OSMesa + glow
├── osmesa_ffi.rs       # #[cfg(feature = "webgl-render")] OSMesa C FFI bindings
├── audio.rs            # Chrome/Blink-compatible OfflineAudioContext + DynamicsCompressorKernel port
└── periodic_wave.rs    # Band-limited PeriodicWave wavetable synthesis (rustfft)
```

## Canvas 2D Engine (`canvas2d.rs` & `text/`)

- **Backing Buffer**: `Canvas2D` owns a premultiplied RGBA8 `Vec<u8>` pixel buffer. Paint operations construct an ephemeral `skia_safe::Surface` via `Surface::new_raster_direct` borrowing that buffer, giving `get_image_data`, `put_image_data`, and text blitting direct access without self-referential lifetimes.
- **Drawing Features**: Paths (`Path2D`, arcs, Bézier curves, SVG path strings), fills/strokes, linear / radial / **conic** (`createConicGradient`) gradients, transforms, clipping paths, alpha/blend modes (`globalCompositeOperation`), shadows, filters, and `drawImage` decoding via `image`.
- **Text Pipeline**:
  ```text
  ctx.font + text ─► font_shorthand (ParsedFont)
                  ─► FontDatabase (OS-aware family fallback over bundled TTFs)
                  ─► rustybuzz (ShapedRun)
                  ─► swash (GlyphBitmap) ─► composite onto RGBA8 buffer
  ```
  `measure_text_metrics` populates `width`, `actual_bounding_box_{left,right,ascent,descent}`, `font_bounding_box_{ascent,descent}`, `em_height_{ascent,descent}`, and `{hanging,alphabetic,ideographic}_baseline`.
- **Deterministic Fingerprint Noise**:
  - Each `Canvas2D::new(width, height, os_name, seed)` receives the profile's deterministic `canvas_seed` (derived from `StealthProfile`).
  - `to_data_url()` encodes exact rendered PNG bytes; `to_data_url_with_jitter()` applies a **PCG32-style PRNG** seeded from `self.seed` perturbing ~5% of pixels by `±1` RGB channel value before PNG encoding.
  - Because the PRNG is deterministic per `seed`, repeated canvas probes inside the same profile produce identical hashes (passing consistency detectors like DataDome), while distinct profiles produce distinct fingerprints.

## WebGL Emulation & Optional Software Rendering (`webgl.rs`, `webgl_render.rs`)

- **Default (`WebGLParams`)**: Emulates WebGL 1/2 parameter queries cleanly from the active [`StealthProfile`](../reference/stealth.md) GPU profile — including `VENDOR`, `RENDERER`, `VERSION`, `SHADING_LANGUAGE_VERSION`, `WEBGL_debug_renderer_info` (`UNMASKED_VENDOR_WEBGL`, `UNMASKED_RENDERER_WEBGL`), texture/renderbuffer/viewport/vertex/fragment uniform limits, `ShaderPrecision` formats, and realistic extension lists (NVIDIA, AMD, Intel, Apple, Adreno/Mali presets).
- **Optional `--features webgl-render` (`WebGLContext`)**: Compiles real software OpenGL shader compilation, draw calls, and pixel readback using OSMesa + `glow 0.18` inside a single-threaded (`!Send`, `!Sync`) context seeded with the profile seed. Disabled by default to keep binaries lean.

## Web Audio Fingerprint (`audio.rs` & `periodic_wave.rs`)

`AudioFingerprint` implements a Chrome/Blink-compatible `OfflineAudioContext(1, 5000, 44100)` DSP pipeline (10 kHz band-limited triangle oscillator → Rust port of WebKit/Blink's BSD-3 `DynamicsCompressorKernel.cpp` using `f32` arithmetic, 6 ms pre-delay buffer, adaptive 4th-order release curve, and `asin`/`sin` gain warping), deterministically parameterized by `StealthProfile.audio_seed`.

## Related Documentation

- [`reference/stealth.md`](../reference/stealth.md) — `StealthProfile` GPU presets, `canvas_seed`, `audio_seed`, and Bayesian generator
- [`architecture/js-runtime.md`](js-runtime.md) — Native WebIDL `CanvasRenderingContext2D`, `WebGLRenderingContext`, and `OfflineAudioContext` bindings
