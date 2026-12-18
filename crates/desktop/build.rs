use std::{env, fs, path::PathBuf, process::Command};

// The MSVC linker can find its tools without a Developer Command Prompt.
// Locate the Windows SDK resource compiler in that case too.
fn resource_compiler() -> PathBuf {
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let file = PathBuf::from(bin).join("x64/rc.exe");
        if file.is_file() {
            return file;
        }
    }
    let root = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)").map(|p| PathBuf::from(p).join("Windows Kits/10"))
    });
    root.and_then(|sdk| {
        fs::read_dir(sdk.join("bin"))
            .ok()?
            .flatten()
            .map(|entry| entry.path().join("x64/rc.exe"))
            .filter(|file| file.is_file())
            .max()
    })
    .unwrap_or_else(|| "rc.exe".into())
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        manifest.display()
    );
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=version.rc.in");
    println!("cargo:rerun-if-changed=../../assets/brand/btcquant.ico");
    println!("cargo:rerun-if-env-changed=BTCQ_BUILD_VERSION");
    let version =
        env::var("BTCQ_BUILD_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    assert!(
        !version.is_empty()
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c)),
        "invalid product version"
    );
    let numbers = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ];
    let rc = include_str!("version.rc.in")
        .replace("@NUMBERS@", &numbers.join(","))
        .replace("@FILE_VERSION@", &numbers.join("."))
        .replace("@PRODUCT_VERSION@", &version);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("../../assets/brand/btcquant.ico", out.join("btcquant.ico"))
        .expect("copy BTCQuant icon for rc.exe");
    fs::write(out.join("version.rc"), rc).expect("write Windows version resource");
    let status = Command::new(resource_compiler())
        .current_dir(&out)
        .args(["/nologo", "/fo", "version.res", "version.rc"])
        .status()
        .expect("Windows SDK rc.exe is required to build BTCQuant for MSVC");
    assert!(
        status.success(),
        "Windows version resource compilation failed"
    );
    println!(
        "cargo:rustc-link-arg-bins={}",
        out.join("version.res").display()
    );
}
