// Trivial Babylon.js scene for the `trivial_scene` Rust example, structured "rust-driven" like
// BabylonNative's HeadlessScreenshotApp: instead of `engine.runRenderLoop`, JavaScript exposes
// named global entry points that the native (Rust) host invokes each frame through Node-API.
//
//   startup()      — build the engine + scene once (a lit red box on a blue background).
//   renderFrame()  — advance the animation and render exactly one frame into the host's target.
//
// The host owns the D3D11 render target, so — unlike HeadlessScreenshotApp — there is no
// ExternalTexture / RenderTargetTexture indirection: `scene.render()` draws straight into the
// Device's back-buffer render target.
var _scene = null;
var _box = null;
var _frame = 0;

globalThis.startup = function () {
    var engine = new BABYLON.NativeEngine();
    _scene = new BABYLON.Scene(engine);
    _scene.clearColor = new BABYLON.Color4(0.15, 0.25, 0.55, 1.0);

    new BABYLON.ArcRotateCamera("camera", 0.9, 1.1, 4.0, BABYLON.Vector3.Zero(), _scene);
    var light = new BABYLON.HemisphericLight("light", new BABYLON.Vector3(0.3, 1.0, 0.2), _scene);
    light.intensity = 1.0;

    _box = BABYLON.MeshBuilder.CreateBox("box", { size: 1.6 }, _scene);
    var material = new BABYLON.StandardMaterial("material", _scene);
    material.diffuseColor = new BABYLON.Color3(0.90, 0.25, 0.15);
    material.emissiveColor = new BABYLON.Color3(0.20, 0.03, 0.02);
    _box.material = material;

    console.log("scene created at " + engine.getRenderWidth() + "x" + engine.getRenderHeight());
};

globalThis.renderFrame = function () {
    _box.rotation.y += 0.03;
    _box.rotation.x += 0.01;
    _scene.render();
    if (_frame % 30 === 0) {
        console.log("rendered frame " + _frame);
    }
    _frame++;
};
