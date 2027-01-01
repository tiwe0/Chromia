# Canvas — Skia 2D 渲染、文本塑形、WebGL 与 Web Audio

> **语言**：[English](../../architecture/canvas.md) | 简体中文

Chromia 的图形渲染、字体排印、WebGL 与音频指纹引擎位于 `chromia` crate 内部的 `crates/chromia/src/canvas/`（采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可，见根目录 [`LICENSE`](../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)；上游 `browser_oxide` 的 MIT/Apache-2.0 声明保留在 [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)；所有第三方渲染/塑形依赖均遵循 `deny.toml` 宽松许可策略）。

现代反爬系统（Cloudflare Turnstile、DataDome、Akamai、CreepJS）会执行真实 Canvas 2D 图形与文字绘制，通过 `getImageData()` / `toDataURL()` 校验像素数据、多次重绘检测随机噪声一致性、探测 WebGL 参数与着色器精度，并对 `OfflineAudioContext` 波形做哈希。Chromia 执行真实 CPU 渲染与数字信号处理，而非返回虚假静态哈希。

## 已核验的依赖栈（`crates/chromia/Cargo.toml`，`0.2.1`）

| Crate | 版本 | 用途 |
|---|---|---|
| `skia-safe` | `0.99` | CPU 光栅 **Canvas 2D** 渲染（`Surface::new_raster_direct`）——与 Chrome 同源的 Skia 引擎（已取代早期 `tiny-skia` 原型） |
| `fontdb` | `0.23` | 进程内字体数据库，内置 Liberation Sans/Serif/Mono、DejaVu Sans 与 Noto Sans `.ttf` 字体文件 |
| `rustybuzz` | `0.20` | 兼容 HarfBuzz 的文本塑形引擎，输出定位字形序列（`ShapedRun`） |
| `swash` | `0.2` | 字形轮廓光栅化（`GlyphBitmap`）与兼容 Chrome 的 `TextMetrics` 度量（已取代早期 `ab_glyph` 占位实现） |
| `png` + `flate2`（`zlib-rs`） | `0.17` / `1` | 确定性 PNG 编码（`zlib-rs` 后端用于严格锁定 PNG 字节级一致性） |
| `image` | `0.25`（`png`, `jpeg`） | `drawImage` 与画布图像解码 |
| `rustfft` | `6` | Web Audio `PeriodicWave` 限带傅里叶波表合成 |
| `glow` *（可选特性 `webgl-render`）* | `0.18` | 通过 OSMesa FFI（`osmesa_ffi.rs`）提供软件 OpenGL WebGL 渲染（默认关闭，因 OSMesa 会增加约 15 MB 体积） |

## 模块结构（`0.2.1`）

```text
crates/chromia/src/canvas/
├── mod.rs                # 导出 Canvas2D, Path2D, WebGLParams, AudioFingerprint, AudioParams, WaveType
├── canvas2d.rs           # 基于 skia-safe 的 Canvas2D 状态机与确定性像素微扰
├── path.rs               # Path2D 几何路径构造器
├── svg_path.rs           # 供 Path2D(d) 使用的 SVG 路径数据解析器
├── text/
│   ├── mod.rs            # TextMetrics（12 项规范字段）、measure_text_metrics、rasterize_text
│   ├── font_shorthand.rs # CSS ctx.font 简写解析器（ParsedFont）
│   ├── font_database.rs  # FontDatabase 字体族与 OS 回退解析
│   ├── shaper.rs         # rustybuzz 文本塑形 → ShapedRun
│   └── raster.rs         # swash 字形光栅化 → GlyphBitmap
├── fonts/                # 内置 Liberation Sans/Serif/Mono、DejaVuSans、NotoSans TTF 字体及许可证
├── webgl.rs              # WebGLParams GPU 能力与参数模拟（UNMASKED_VENDOR/RENDERER、各项上限）
├── webgl_render.rs       # #[cfg(feature = "webgl-render")] 基于 OSMesa + glow 的 WebGLContext
├── osmesa_ffi.rs         # #[cfg(feature = "webgl-render")] OSMesa C FFI 绑定
├── audio.rs              # 兼容 Chrome/Blink 的 OfflineAudioContext 与 DynamicsCompressorKernel 移植
└── periodic_wave.rs      # 基于 rustfft 的限带 PeriodicWave 波表合成
```

## Canvas 2D 引擎（`canvas2d.rs` 与 `text/`）

- **像素缓冲设计**：`Canvas2D` 持有预乘 RGBA8 `Vec<u8>` 像素缓冲区。每次绘制通过 `Surface::new_raster_direct` 创建临时借用该缓冲区的 `skia_safe::Surface`，使 `get_image_data`、`put_image_data` 与文本光栅贴图可直接读写像素而无需自引用生命周期。
- **绘制能力**：路径（`Path2D`、圆弧、贝塞尔曲线、SVG 路径字符串）、填充/描边、线性/径向/**圆锥**（`createConicGradient`）渐变、矩阵变换、裁剪路径、透明度与混合模式（`globalCompositeOperation`）、阴影、滤镜，以及经 `image` 解码的 `drawImage`。
- **文本渲染管线**：
  ```text
  ctx.font + text ─► font_shorthand (ParsedFont)
                  ─► FontDatabase（基于内置 TTF 的 OS 感知字体族回退）
                  ─► rustybuzz (ShapedRun)
                  ─► swash (GlyphBitmap) ─► 合成到 RGBA8 像素缓冲
  ```
  `measure_text_metrics` 完整填充 `width`、`actual_bounding_box_{left,right,ascent,descent}`、`font_bounding_box_{ascent,descent}`、`em_height_{ascent,descent}` 与 `{hanging,alphabetic,ideographic}_baseline`。
- **确定性指纹微扰**：
  - `Canvas2D::new(width, height, os_name, seed)` 接收来自 `StealthProfile` 的确定性 `canvas_seed`。
  - `to_data_url()` 编码精确渲染的 PNG 字节；`to_data_url_with_jitter()` 使用由 `self.seed` 播种的 **PCG32 风格 PRNG**，在编码前对约 5% 的像素施加 `±1` RGB 通道确定性微扰。
  - 由于噪声由 `seed` 确定性生成，同一配置内多次 Canvas 探针输出完全一致（通过 DataDome 等一致性校验），而不同配置拥有各自独立的稳定指纹。

## WebGL 模拟与可选软件渲染（`webgl.rs`、`webgl_render.rs`）

- **默认模式（`WebGLParams`）**：依据当前 [`StealthProfile`](../reference/stealth.md) 的 GPU 配置模拟 WebGL 1/2 参数查询，覆盖 `VENDOR`、`RENDERER`、`VERSION`、`SHADING_LANGUAGE_VERSION`、`WEBGL_debug_renderer_info`（`UNMASKED_VENDOR_WEBGL`、`UNMASKED_RENDERER_WEBGL`）、纹理/渲染缓冲/视口/顶点与片元统一变量上限、`ShaderPrecision` 精度结构以及真实扩展列表（NVIDIA、AMD、Intel、Apple、Adreno/Mali 预设）。
- **可选特性 `--features webgl-render`（`WebGLContext`）**：启用 OSMesa + `glow 0.18` 单线程（`!Send`、`!Sync`）软件 OpenGL 上下文，支持真实着色器编译、绘制调用与像素回读；默认关闭以保持发行包精简。

## Web Audio 指纹（`audio.rs` 与 `periodic_wave.rs`）

`AudioFingerprint` 实现了与 Chrome/Blink 一致的 `OfflineAudioContext(1, 5000, 44100)` DSP 管线（10 kHz 限带三角波振荡器 → 从 WebKit/Blink BSD-3 `DynamicsCompressorKernel.cpp` 移植的 Rust `f32` 动态压缩器，含 6 ms 预延迟缓冲、4 阶自适应释放曲线与 `asin`/`sin` 增益映射），由 `StealthProfile.audio_seed` 确定性参数化。

## 相关文档

- [`reference/stealth.md`](../reference/stealth.md) — `StealthProfile` GPU 预设、`canvas_seed`、`audio_seed` 与贝叶斯指纹生成器
- [`architecture/js-runtime.md`](js-runtime.md) — 原生 WebIDL `CanvasRenderingContext2D`、`WebGLRenderingContext` 与 `OfflineAudioContext` 绑定
