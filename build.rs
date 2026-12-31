fn main() {
    println!("cargo:rustc-env=STILL_HOST={}", std::env::var("TARGET").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
}
