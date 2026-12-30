use std::{env, fs, path::PathBuf, process::Command};

fn resource_compiler() -> PathBuf {
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let rc = dir.join("rc.exe");
            if rc.is_file() {
                return rc;
            }
        }
    }
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("ProgramFiles(x86)")
                .map(|p| PathBuf::from(p).join("Windows Kits").join("10"))
        })
        .expect("Windows SDK not found; install the Windows SDK for MSVC");
    let bin = sdk.join("bin");
    let mut versions: Vec<_> = fs::read_dir(&bin)
        .expect("Cannot read Windows SDK bin directory")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    versions.sort();
    versions.reverse();
    versions.push(bin);
    let host = match env::var("HOST").unwrap_or_default().as_str() {
        "aarch64-pc-windows-msvc" => "arm64",
        "i686-pc-windows-msvc" => "x86",
        _ => "x64",
    };
    for version in versions {
        for arch in [host, "x64", "x86"] {
            let rc = version.join(arch).join("rc.exe");
            if rc.is_file() {
                return rc;
            }
        }
    }
    panic!("Windows SDK resource compiler rc.exe not found");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/aiimgpaste.ico");
    println!("cargo:rerun-if-changed=assets/aiimgpaste.rc");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("aiimgpaste.res");
    let assets = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest")).join("assets");
    let status = Command::new(resource_compiler())
        .current_dir(assets)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg("aiimgpaste.rc")
        .status()
        .expect("Could not execute rc.exe");
    assert!(status.success(), "Windows icon resource compilation failed");
    println!("cargo:rustc-link-arg={}", out.display());
}
