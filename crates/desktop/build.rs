//! 构建脚本的唯一职责：把 DPI 感知清单塞进 exe。
//!
//! 没有它，Windows 会把进程当成 DPI 不感知，按缩放比例整体放大画面——
//! 布局算出来的 1280 逻辑像素只画得出三分之一，右侧被裁掉。用
//! `link.exe /MANIFESTINPUT:` 合并清单，不需要额外依赖。

fn main() {
    // 按目标平台判断，Linux 构建和交叉编译不能收到 MSVC 专用参数。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("app.manifest");
    if manifest.exists() {
        // MSVC 链接器：/MANIFESTINPUT 必须配 /MANIFEST:EMBED，否则 LNK1220
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest.display()
        );
        println!("cargo:rerun-if-changed=app.manifest");
    }
}
