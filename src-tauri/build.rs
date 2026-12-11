fn main() {
    println!("cargo:rerun-if-env-changed=PROFILE");
    if std::env::var("PROFILE").as_deref() == Ok("release") && tauri_build::is_dev() {
        panic!(
            "Release builds require embedded frontend assets. Use `cargo build --release -p baka-music-desktop --features custom-protocol` or `npm run build`."
        );
    }
    tauri_build::build()
}
