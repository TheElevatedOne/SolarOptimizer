// The DLL is loaded as xinput1_3.dll, so it has to export XInput under the same names and ordinals.
// The game imports ordinals 2 and 3. Rust can't set ordinals itself, so a .def file does it.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rerun-if-changed=exports.def");
    println!("cargo:rustc-cdylib-link-arg={dir}/exports.def");
}
