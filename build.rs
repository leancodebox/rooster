use std::{fs, path::Path};

fn assets(dir: &Path, source: &mut String) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            assets(&path, source)
        } else if entry.file_type().unwrap().is_file() {
            let url = path.strip_prefix("webdist").unwrap().to_str().unwrap();
            source.push_str(&format!(
                "{url:?} => Some(include_bytes!({:?})),\n",
                path.canonicalize().unwrap()
            ));
        }
    }
}
fn main() {
    println!("cargo:rerun-if-changed=webdist");
    let mut source = String::from("fn embedded(url:&str)->Option<&'static [u8]>{match url {");
    assets(Path::new("webdist"), &mut source);
    source.push_str("_=>None,}}");
    fs::write(
        Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        source,
    )
    .unwrap();

    if std::env::var_os("CARGO_FEATURE_DESKTOP").is_none() {
        return;
    }
    println!("cargo:rerun-if-changed=macos/Desktop.m");
    let obj = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("desktop.o");
    assert!(
        std::process::Command::new("clang")
            .args([
                "-fobjc-arc",
                "-fblocks",
                "-Wall",
                "-Werror",
                "-O2",
                "-c",
                "macos/Desktop.m",
                "-o"
            ])
            .arg(&obj)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-arg={}", obj.display());
    for framework in ["AppKit", "Foundation", "UserNotifications"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
