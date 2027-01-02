fn main() {
    // Without this line, touching any file of the package, even a test,
    // recompiles the engine.
    println!("cargo:rerun-if-changed=build.rs");

    // Link OSMesa for software OpenGL rendering (WebGL support)
    if cfg!(feature = "webgl-render") && cfg!(unix) {
        println!("cargo:rustc-link-lib=OSMesa");
    }
}
