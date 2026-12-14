use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!("cargo:rerun-if-changed=src/macos_location.m");
        println!("cargo:rerun-if-changed=src/macos_remote.m");
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let obj_loc = out_dir.join("macos_location.o");
        let obj_remote = out_dir.join("macos_remote.o");
        let lib = out_dir.join("libdump_macos_loc.a");

        for (src, obj) in [
            ("src/macos_location.m", &obj_loc),
            ("src/macos_remote.m", &obj_remote),
        ] {
            let status = Command::new("clang")
                .args(["-c", "-fobjc-arc", "-O2", "-mmacosx-version-min=12.3", src, "-o"])
                .arg(obj)
                .status()
                .expect("Failed to invoke clang for macOS Objective-C file");
            assert!(status.success(), "clang failed compiling {}", src);
        }

        let status = Command::new("ar")
            .args(["rcs"])
            .arg(&lib)
            .arg(&obj_loc)
            .arg(&obj_remote)
            .status()
            .expect("Failed to invoke ar for libdump_macos_loc.a");
        assert!(status.success(), "ar failed creating libdump_macos_loc.a");

        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=dump_macos_loc");
        println!("cargo:rustc-link-lib=framework=CoreLocation");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=ScreenCaptureKit");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=CoreImage");
        println!("cargo:rustc-link-lib=framework=CoreServices");
        println!("cargo:rustc-link-lib=framework=ImageIO");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=ApplicationServices");
    }

    tauri_build::build()
}
