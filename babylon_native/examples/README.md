# babylon_native examples

Runnable examples for the safe `babylon_native` crate. The JavaScript assets (the Babylon.js
engine bundle) are sourced from **npm**, exactly like the BabylonNative sample apps
(`.babylon-native/Apps/package.json`) — they are large and are **not** checked in.

## Setup

Install the engine bundle from npm (pins `babylonjs ^9.15.0`, matching BabylonNative):

```sh
cd babylon_native/examples
npm install
```

This populates `examples/node_modules/babylonjs/babylon.max.js` (~8.4 MB), which the examples read
at runtime.

## Examples

### `trivial_scene`

Boots a runtime, loads `babylon.max.js`, builds a lit rotating box on a blue background in
JavaScript (the scene lives in [`scene.js`](./scene.js), embedded via `include_str!`), then renders
it into a host-owned D3D11 target **driven from Rust** (like BabylonNative's `HeadlessScreenshotApp`):
`scene.js` exposes `startup()` / `renderFrame()` globals, and the host calls them each frame through
Node-API (`napi::call_global_function`) inside a `start_frame` / `finish_frame` bracket. It then
reads the pixels back and writes `examples/trivial_scene.bmp`.

```sh
cargo run --example trivial_scene
```

Windows-only (Chakra + D3D11). Uses the WARP software rasterizer, so it runs headless (no GPU or
display required).
