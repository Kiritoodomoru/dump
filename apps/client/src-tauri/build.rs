use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!("cargo:rerun-if-changed=src/macos_location.m");
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let obj = out_dir.join("macos_location.o");
        let lib = out_dir.join("libdump_macos_loc.a");

        let status = Command::new("clang")
            .args([
                "-c",
                "-fobjc-arc",
                "-O2",
                "src/macos_location.m",
                "-o",
            ])
            .arg(&obj)
            .status()
            .expect("Failed to invoke clang for macos_location.m");
        assert!(status.success(), "clang failed compiling macos_location.m");

        let status = Command::new("ar")
            .args(["rcs"])
            .arg(&lib)
            .arg(&obj)
            .status()
            .expect("Failed to invoke ar for libdump_macos_loc.a");
        assert!(status.success(), "ar failed creating libdump_macos_loc.a");

        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=dump_macos_loc");
        println!("cargo:rustc-link-lib=framework=CoreLocation");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }

    tauri_build::build()
}
