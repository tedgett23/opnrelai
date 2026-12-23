//! Makes sure the UI directory exists so the backend also compiles without a UI build.
use std::path::Path;

fn main() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/build");
    if !ui.exists() {
        std::fs::create_dir_all(&ui).expect("create web/build");
        println!("cargo:warning=web/build is missing; run `pnpm build` in web/ to embed the UI");
    }
    println!("cargo:rerun-if-changed=../../web/build");
    println!("cargo:rerun-if-changed=../../migrations");
}
