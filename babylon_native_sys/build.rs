use git2::Repository;
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("Working dir: {}", out_dir.display());

    // The BabylonNative checkout + CMake build is a very expensive (~1hr) artifact, so it must
    // live in a stable location that survives `cargo clean` and OUT_DIR fingerprint changes —
    // NOT under OUT_DIR (which is a hash-suffixed, ephemeral per-build directory).
    //
    // Resolution order:
    //   1. `BABYLON_NATIVE_DIR` env var (absolute path) — point at an existing checkout.
    //   2. `<babylon_native_sys>/.babylon-native` — default persistent cache (git-ignored),
    //      inside this crate's own directory. We deliberately do NOT use the parent directory:
    //      when the crate is consumed as a crates.io dependency, `CARGO_MANIFEST_DIR` is the
    //      extracted `~/.cargo/registry/src/<index>/babylon_native_sys-<ver>/`, whose parent is
    //      the shared registry `src/` root holding every other crate's source — cloning a
    //      multi-GB BabylonNative checkout there would pollute unrelated crates. Keeping it under
    //      the crate dir stays self-contained across workspace, git-dep, and registry consumption.
    println!("cargo:rerun-if-env-changed=BABYLON_NATIVE_DIR");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_dir = match env::var_os("BABYLON_NATIVE_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => manifest_dir.join(".babylon-native"),
    };

    // check out native source
    let upstream_commit = env::var("CARGO_PKG_VERSION_PRE").expect("Cargo version prerelease");
    let repo = if !repo_dir.exists() {
        println!("Cloning babylon native source to {}", repo_dir.display());
        Repository::clone_recurse("https://github.com/BabylonJS/BabylonNative.git", &repo_dir)
            .expect("Native lib clone")
    } else {
        println!("Reusing babylon native checkout at {}", repo_dir.display());
        Repository::open(&repo_dir).expect("Native lib open")
    };
    repo.find_remote("origin")
        .expect("Origin lookup")
        .fetch(&[&upstream_commit], None, None)
        .expect("Fetch");

    let commit = repo
        .find_commit_by_prefix(&upstream_commit)
        .expect("Commit lookup");
    repo.checkout_tree(commit.as_object(), None)
        .expect("checkout");

    // Derive the Visual Studio generator platform from the Cargo target arch, and the
    // CMake build config from the Cargo profile — no custom features needed.
    let cmake_platform = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "ARM64",
        Ok(other) => panic!("Unsupported target arch for BabylonNative: {other}"),
        Err(e) => panic!("CARGO_CFG_TARGET_ARCH not set: {e}"),
    };
    // BabylonNative's CMake config selects the MSVC runtime library (CMP0091): a `Debug` config
    // links the *debug* CRT (`/MDd`, plus `/RTC1`), but Rust always links the *release* CRT and
    // the two cannot be mixed in one binary. `RelWithDebInfo` would keep the release CRT while
    // adding debug info, but it currently fails DirectXTK's shader-compile custom build step
    // (which Release does not), so we always build the well-tested Release config regardless of
    // Cargo's profile. Native debug symbols for BabylonNative are a later concern.
    let cmake_config = "Release";

    // run configure of native lib: `cmake -B build/win32 -A <platform>`
    let build_dir = format!("build/{cmake_platform}-{cmake_config}");
    let status = Command::new("cmake")
        .args(["-B", &build_dir, "-A", cmake_platform])
        .current_dir(&repo_dir)
        .status()
        .expect("Spawn configure");
    assert!(status.success(), "cmake configure failed with {status}");

    // run build of native lib: `cd build/win32 && cmake --build . --config <config>`
    let build_dir = repo_dir.join(&build_dir);
    let status = Command::new("cmake")
        .args(["--build", ".", "--config", cmake_config])
        .current_dir(&build_dir)
        .status()
        .expect("Spawn build");
    assert!(status.success(), "cmake build failed with {status}");

    // install native lib: `cmake --install . --config <config>`
    let status = Command::new("cmake")
        .args(["--install", ".", "--config", cmake_config])
        .current_dir(&build_dir)
        .status()
        .expect("Spawn install");
    assert!(status.success(), "cmake install failed with {status}");

    // ---- cxx bindings -----------------------------------------------------
    // The whole `install/include` tree is self-contained: every angle-bracket include resolves
    // to Babylon/*, napi/*, the C++ stdlib, or the Windows SDK / DirectXTK. So two include roots
    // suffice — the install root and the DirectXTK subdir. `src` is added so the generated cxx
    // glue can resolve `include!("shim.h")`.
    let install_dir = build_dir.join("install");
    let include_dir = install_dir.join("include");
    let directxtk_dir = include_dir.join("directxtk");
    let lib_dir = install_dir.join("lib");

    // cxx_build parses the `#[cxx::bridge]` in src/lib.rs, generates the C++/Rust glue, and
    // returns a `cc::Build`. We add our hand-written shim.cpp, the BabylonNative include roots,
    // MSVC C++20 flags, and recommended security-hardening flags for the shim's own translation
    // units (`/guard:cf` Control Flow Guard, `/sdl` additional security checks,
    // `/Qspectre` Spectre-mitigated codegen), then compile everything into one static lib.
    cxx_build::bridge("src/lib.rs")
        .file("src/shim.cpp")
        .include(&include_dir)
        .include(&directxtk_dir)
        .include("src")
        .flag_if_supported("/std:c++20")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/Zc:__cplusplus")
        .flag_if_supported("/guard:cf")
        .flag_if_supported("/sdl")
        .flag_if_supported("/Qspectre")
        .define("NOMINMAX", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .compile("babylon_native_shim");

    // Control Flow Guard only takes effect if the final image is linked with `/GUARD:CF`, so
    // propagate it to the linker for anything that links this crate (the -sys rlib is linked into
    // the eventual binary / test executables).
    println!("cargo:rustc-link-arg=/guard:cf");

    // ---- linking ----------------------------------------------------------
    // Link every BabylonNative static lib from the install tree. These are static archives, so
    // the linker only pulls in objects that are actually referenced by the generated glue —
    // listing all of them just satisfies transitive references without bloating the output.
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    for entry in lib_dir.read_dir().expect("read install/lib") {
        let path = entry.expect("lib entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("lib") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                println!("cargo:rustc-link-lib=static={stem}");
            }
        }
    }

    // System libraries the BabylonNative static libs depend on but don't carry themselves:
    //   - Graphics/D3D11 backend: d3d11, dxgi, d3dcompiler, dxguid
    //   - Chakra JS engine (NAPI_JAVASCRIPT_ENGINE=Chakra): the in-box JSRT import lib chakrart
    //   - UrlLib's Win32/WinRT backend: oleaut32 (BSTR/SetErrorInfo), runtimeobject (RoActivation),
    //     pathcch (PathCch*), plus the usual ole32/uuid/user32/gdi32.
    // Additional ones can be added here as undefined-symbol errors surface.
    for syslib in [
        "d3d11",
        "dxgi",
        "d3dcompiler",
        "dxguid",
        "user32",
        "gdi32",
        "ole32",
        "oleaut32",
        "uuid",
        "chakrart",
        "runtimeobject",
        "pathcch",
    ] {
        println!("cargo:rustc-link-lib=dylib={syslib}");
    }

    // Rebuild the bindings when the bridge or shim source changes.
    println!("cargo:rerun-if-changed=src/lib.rs");
    println!("cargo:rerun-if-changed=src/shim.h");
    println!("cargo:rerun-if-changed=src/shim.cpp");
}
