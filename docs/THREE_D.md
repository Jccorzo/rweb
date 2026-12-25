# The 3D view

`rweb-3d` shows a page's `Scene3dDesc`: glTF models with physically based shading, lights, an
orbit camera, picking, and an optional full-surface WGSL shader written by the page. A page
builds the description with the SDK (`rweb::scene`, or in TypeScript `scenePage`); it reaches the
browser as bytes that any language can write ([`SCENE.md`](SCENE.md)), or in the Rust SDK's own
encoding when the server or the scene does not have that form; the runtime hands it to the view;
nothing the page writes reaches a GPU without passing the checks below.

```rust
use rweb::prelude::*;

#[page("/showroom")]
pub fn showroom() -> Scene3dDesc {
    let camera = Camera3d::perspective(45.0)
        .eye([0.0, 3.0, 8.0])
        .orbit(OrbitControls::new().distance(3.0, 20.0).auto_rotate(8.0));
    Scene3dDesc::new(camera)
        .light(Light3d::directional([-0.4, -1.0, -0.6], Color::WHITE, 3.0))
        .model(Model3d::new("parcel", "/models/parcel.glb").pickable(true))
        .shader(ShaderCanvas::new(SKY).param(0, [0.5, 0.6, 0.8, 1.0]))
}
```

`examples/orders` serves this page at `/showroom`, with its models generated when the server
starts.

## Layers

| Module | Feature | What it is |
|---|---|---|
| `wgsl_guard` | none | The gate for page shaders (below). |
| `quota` | none | Per-origin GPU memory budgets: a ledger, accounts per tab, reservations that release on drop, an allocator every GPU object goes through, and a fake GPU for tests. |
| `loader`, `glb` | none | glTF 2.0 loading for hostile input; a GLB writer for tests, benches and the example. |
| `camera`, `bvh`, `draw` | none | The orbit camera, per-primitive BVHs, the cleaned scene, draw lists with instancing, and picking. |
| `loading`, `view` | none | The model store (one state per source, generations for late answers) and `Viewport`, the view's whole state without a GPU. |
| `gpu` | `wgpu` | The renderer: forward PBR, MSAA, instancing, the shader canvas, `WgpuSurface`, `ReadbackSurface` and `PresentSurface`. |
| `gpui` | `gpui` | `Scene3dView`, the GPUI element: input, fetching through the embedder, frames, status. |

Everything without a feature builds for `wasm32-unknown-unknown`, with no
clock, timer, thread or GPU. The `wgpu` feature also builds for `wasm32-unknown-unknown`
(WebGPU and WebGL back ends); see the gaps below for what it does not do there yet.

## The two presentation paths

A frame reaches the window by one of two paths, both behind the `WgpuSurface` trait:

1. **Shared device (zero readback).** Render with the window's own wgpu device into a
   texture the window's compositor samples in the same frame.
2. **Readback (fallback).** Render on rweb's own device into an offscreen target, copy it
   into a mapped buffer, and paint the pixels as an image (`ReadbackSurface`). It costs one
   copy to the CPU and one upload into GPUI's sprite atlas per drawn frame; frames are drawn
   only when something changed.

Path 1 is **not available in any GPUI build rweb links** (gpui-kit 0.10.0 over gpui-pre
0.3.12, or its `gpui-fast` 0.1.x option):

| Platform | GPUI renderer | Shared path | Why |
|---|---|---|---|
| macOS | Metal (not wgpu) | no | `Window::paint_surface` takes a `CVPixelBuffer`, and the Metal renderer only draws bi-planar YUV (`420YpCbCr8BiPlanarFullRange`) surfaces; there is no wgpu device to share. |
| Linux (X11, Wayland) | wgpu | no | The renderer's `WgpuContext` (device, queue) is private to the platform client, `PlatformWindow` exposes no device, and the wgpu renderer ignores surface primitives. |
| Windows | DirectX 11 with `gpui-fast`; wgpu in gpui-pre | no | Same as Linux for wgpu; no wgpu device under DirectX. |
| Web | wgpu (WebGPU/WebGL) | no | Same: the context is private to the web platform. |

So every platform uses the readback path today. The renderer already takes a surface, so a
shared surface is one more `WgpuSurface` implementation once GPUI offers: an API returning
the window's wgpu device and queue, and a scene primitive that paints an app-supplied texture
view, ordered on that queue. On macOS it would also need GPUI on wgpu's Metal back end, or a
`paint_surface` that accepts RGBA or BGRA `IOSurface`s.

GPUI images are BGRA with straight alpha, so `ReadbackSurface` swizzles and un-premultiplies
while copying (approximate at translucent edges, since the values are sRGB-encoded).

### Presenting to a canvas or window

Without GPUI, a frame can go straight to a surface wgpu presents: a `<canvas>` on the web
(`wgpu::SurfaceTarget::Canvas` or `OffscreenCanvas`), or a native window. No readback.
`GpuContext::request_presenting(target)` creates the surface, picks an adapter that can
present to it (WebGPU where the browser has it, WebGL 2 otherwise, on wasm32) and returns the
context with a `PresentSurface`; `Renderer::new(ctx, account, surface.format())` then renders
into it like any other `WgpuSurface`, and `finish` presents.

`SurfacePlan::choose` decides from the surface's capabilities, without a device:

- the format: `Rgba8UnormSrgb`, `Bgra8UnormSrgb`, or `Rgba8Unorm` / `Bgra8Unorm` drawn through
  an sRGB view of the same texture (a browser's WebGPU canvas offers no sRGB formats, so the
  shading is encoded by the view, as on every other surface);
- premultiplied alpha where offered (the renderer's output is premultiplied), else what the
  surface offers first;
- `Fifo` presentation where offered.

The surface's images (`PresentSurface::IMAGES`, three) are charged to the tab's account like
any target; a resize reserves the new size before the old is released, and a resize past the
budget is refused with nothing changed. A lost or outdated surface is configured again once;
when no image can be acquired the frame is a `RenderError::Surface` with the reason.

## Page shaders

A `ShaderCanvas` is one WGSL `@fragment` entry point drawn over the whole view, behind the
models. rweb prepends the only binding a shader gets:

```wgsl
struct Rweb { resolution: vec2<f32>, pointer: vec2<f32>, time: f32, frame: u32,
              pointer_down: u32, reserved: u32, params: array<vec4<f32>, 4> }
@group(0) @binding(0) var<uniform> rweb: Rweb;
```

The entry point may take `@builtin(position) vec4<f32>` and `@location(0) vec2<f32>` (the
surface coordinate in `0..1`, origin top left) and returns `@location(0) vec4<f32>`. `params`
are the four values the page sets with `ShaderCanvas::param`.

`wgsl_guard::guard` checks the source, in order, and stops at the first failure with a
diagnostic that has the line and column in the page's source:

1. **Text**: at most 64 KiB; bracket nesting (48) and runs of prefix operators (16) bounded by
   a scan that does not recurse, so naga's recursive parser never sees input deep enough to
   exhaust its stack.
2. **Parse and validate** with naga, every validation flag on and the minimal capability
   set. On native targets on a thread with a large stack; a panic inside naga is caught at
   that thread's join and reported, never unwound through the host.
3. **Interface**: exactly the one entry point and the one binding above; no other resource,
   stage or binding, so the shader always fits the renderer's fixed pipeline layout.
4. **Policy** on the validated module: counts of functions (32), constants (256),
   expressions (8,192) and locals (256) per function; sizes of types, arrays and private
   memory; no `override`s, atomics, barriers, textures, storage or workgroup memory, subgroup
   or ray-query operations; and a **static cost bound**. Every loop must be a `for` over an
   integer counter with constant start, bound and step that nothing else writes; its trip
   count is computed exactly and is at most 1,024. WGSL has no recursion, so the guard adds
   up every operation an invocation can run (calls included, loops multiplied) and refuses a
   shader over 65,536.

The guard also records whether the shader reads `rweb.time` or the pointer, so the view only
animates (asks for frames every vsync) when it does.

**What this does not guarantee.** The bound counts IR operations, not time: transcendental
functions cost more than additions, and the bound is per pixel, so a large view multiplies
it. Drivers compile the shader with their own compilers, which may have bugs. Floating-point
results are whatever the GPU computes. On `wasm32` there are no threads, so only the text
checks and naga's own limits bound the parser's stack, and a panic aborts the module. The
renderer limits the rest: frames are drawn on demand, and on the readback path on rweb's own
device, so a device lost to a driver timeout is reported in the view's status, not a lost
window.

## GPU memory quota

Every buffer and texture the renderer creates, and every model's geometry and decoded image
the loader keeps, is charged to a `GpuAccount` **before** it exists. The runtime keeps one
`VramLedger` per origin, 64 MiB by default (`RuntimeLimits::with_gpu_budget_bytes`), and gives
each tab an account on it, so all tabs of an origin share the budget. A refusal is a value
(`QuotaError::Exceeded { requested, used, budget }`), shown in the view's status; nothing is
created and nothing already held is lost. A tab's account closes when the tab closes: later
reservations are refused, and the bytes come back as its objects drop.

Sizes are computed, not measured: textures by format, size, layers, mip chain and samples,
buffers by length. Drivers add padding and alignment the ledger does not see.

When multisampled targets would not fit, the renderer draws with one sample instead of
refusing the view: at 1920 × 1080, four-sample color and depth take 63 MiB, one-sample depth
8 MiB, and the readback surface 16 MiB either way. Multisampling comes back when the view is
small enough again.

`MemoryUse::gpu` reports a tab's GPU bytes apart from its CPU total: they are not part of
the runtime's memory pressure.

## glTF

`.glb`, and `.gltf` with embedded `data:` buffers and images. The loader never fetches: the
embedder fetches bytes (the runtime allows only paths on the page's own origin, at most
`RuntimeLimits::max_model_bytes`, 32 MiB by default) and passes them in. The input is hostile:
the GLB container is checked with checked arithmetic, the JSON is scanned before it is
deserialized (size, depth, value count, array lengths), and every index, view, accessor and
index value is checked before it is used. Images are decoded one per pump step, after the
geometry, with dimensions read and bounded before any pixel is decoded and a panic inside a
decoder caught.

| | Supported | Not supported (ignored unless noted) |
|---|---|---|
| Container | GLB, `.gltf` with `data:` URIs | external URIs (error), `extensionsRequired` (error) |
| Geometry | triangle lists; positions; normals (computed when missing); first UV set (float or normalized 8/16-bit); 8/16/32-bit indices or none | other primitive modes, sparse accessors, vertex colors, tangents (derived in the shader), second UV sets |
| Scene graph | nodes with matrix or TRS; a mesh used by several nodes is instanced | skins, animations, morph targets, cameras and lights in the file |
| Materials | metallic-roughness PBR: base color, metallic-roughness, normal, occlusion and emissive textures and factors; alpha opaque, mask and blend; double-sided | texture transforms, other extensions |
| Images | PNG, JPEG | others (the material falls back to its factors) |

| Limit (`GltfLimits::DEFAULT`) | Value |
|---|---|
| File | 32 MiB |
| JSON part | 2 MiB, depth 64, 200,000 values |
| Nodes / meshes / primitives | 4,096 / 256 / 1,024 |
| Buffers / textures | 16 / 64 |
| Vertices per primitive / per model | 1,000,000 / 2,000,000 |
| Triangles per model | 2,000,000 |
| Mesh instances | 16,384 |
| Node depth | 32 |
| Texture side | 4,096 px |

A scene holds at most 1,024 models and 8 lights; a frame at most 65,536 instances.

## Camera, input and picking

`OrbitControls` on the page's camera turns on orbiting: left drag rotates, right drag or
shift-drag pans (when `pan` is on), scroll and pinch zoom between the page's distances, and
an idle camera turns at `auto_rotate` degrees per second. Without `OrbitControls` the camera
stays where the page put it. Motion eases toward its goal; the view asks for frames only
while it moves. A release is heard only while the view is drawn: an embedder that stops drawing it
calls `Scene3dView::end_drag`, which turns the camera no further and picks nothing.

A click that did not drag (3 px) picks: a ray from the camera through the pointer is tested
against each `pickable` model's per-primitive BVH, in model space, and the nearest hit is
reported as `Scene3dEvent::Picked` (in the runtime, `TabViewEvent::ScenePicked` with the
model's id). Picking uses the same transforms the renderer draws with; a GPU test checks that
picks and drawn pixels agree.

## Measurements

Release build, Apple M5 (Metal), from `cargo bench -p rweb-3d --features wgpu` (reported,
never asserted):

| What | Result |
|---|---|
| BVH build, 1,000,000 triangles | about 150-170 ms |
| Pick, one ray against that BVH | about 1.7 µs (brute force: about 6-7 ms) |
| Draw list, 100 / 1,000 instances | about 5 / 45 µs |
| Load a 4.4 MiB GLB, 160,000 triangles | about 30 ms |
| Frame, 400 instances (1.6 M triangles), 1280 × 720, 4× MSAA | 3.4 ms with readback, 1.8 ms without |
| Frame, same, 1920 × 1080, 4× MSAA | 5.2-5.7 ms with readback, 2.2 ms without |
| Frame, same, 1920 × 1080 on the 64 MiB default (one sample) | 4.9 ms with readback, 1.7 ms without |

The readback's share of a 1080p frame is about 3 ms.

## Known gaps

- No shared-device presentation (above): every frame is read back and uploaded again.
- On the web, `ReadbackSurface` waits for the mapped buffer by polling the device, which does
  not complete on WebGPU; use `PresentSurface` there. Nothing in the repository drives a
  `PresentSurface` on a page yet: the wasm shell shows scene pages as their HTML
  (`docs/WEB.md`).
- `PresentSurface` is checked natively for its choices and builds for wasm32; it has not been
  run against a browser's canvas.
- No shadows (`Model3d::cast_shadows` is accepted and ignored), no image-based lighting, no
  tone mapping beyond clamping; lights are punctual and ambient.
- The ledger's sizes are estimates of what drivers allocate.
- A closed tab's account stays in its origin's ledger as a closed owner (a few bytes each).
- The GPUI view's keyboard input (arrow keys to orbit) is not wired.
