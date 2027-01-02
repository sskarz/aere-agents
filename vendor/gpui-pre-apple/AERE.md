# gpui-pre-apple 0.3.11 (Aere's copy)

This is `gpui-pre-apple` 0.3.11 from crates.io (Apache-2.0, Zed's `gpui_apple`
snapshot `f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`) with four targeted Metal
memory and cold-launch optimizations:

- **Double-buffered swapchain (`src/metal_renderer.rs`, `src/display_link.rs`):**
  Sets `CAMetalLayer.setMaximumDrawableCount(2)` and
  `CAMetalDisplayLink.setPreferredFrameLatency(1.0)` instead of triple
  buffering with 2-frame latency. Cuts idle `CAMetalLayer` `IOSurface` memory
  from 4 × 15.84 MiB (63.4 MiB) down by 16–32 MiB while lowering display
  latency.
- **Lazy, purgeable path intermediate texture (`src/metal_renderer.rs`):**
  `path_intermediate_texture` (a full-window `MTLStorageMode::Private`
  texture, 15.8 MiB at Retina size) is no longer allocated eagerly on window
  creation/resize or on frames without `Path` primitives. When a frame does
  draw paths, a reference-counted lease marks it `NonVolatile` while in flight
  and transitions it to `MTLPurgeableState::Empty` once all path command
  buffers complete so macOS reclaims its backing store immediately when idle.
- **Bounded idle instance buffer pool (`src/metal_renderer.rs`):**
  `InstanceBufferPool::release` retains at most one warm 2 MiB buffer when
  idle instead of pinning extra burst buffers permanently.
- **Auto-precompiled Metal shaders (`build.rs`, `src/metal_renderer.rs`):**
  Even when `gpui-kit` enables `runtime_shaders`, `build.rs` compiles
  `shaders.metallib` with `xcrun metal` / `metallib` whenever the Metal
  Toolchain is installed (eliminating cold-boot Metal shader JIT), and falls
  back cleanly to runtime shader compilation when `MetalToolchain` is absent
  (e.g. Xcode 26+/27+ without the optional Metal Toolchain component) or when
  `AERE_RUNTIME_SHADERS=1` is set.
- **Trimmed `image` crate features (`Cargo.toml`):**
  `gpui-pre-apple` only uses `image::RgbaImage` / `image::Rgba`, so unused
  image codec features (`exr`, `dds`, `hdr`, `qoi`, `rayon`, etc.) are omitted.
- **Shader indentation hygiene (`src/shaders.metal`):**
  Replaced upstream spaces-before-tabs on lines 973–976 and 991–993 with spaces
  so `git diff --check` stays clean.

The workspace patches this copy in via `[patch.crates-io]` in the root
`Cargo.toml`.
