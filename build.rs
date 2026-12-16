fn main() {
    pkg_config::Config::new()
        .atleast_version("0.80")
        .probe("poppler-glib")
        .expect("poppler-glib development library not found via pkg-config");
    println!("cargo:rerun-if-changed=build.rs");
}
