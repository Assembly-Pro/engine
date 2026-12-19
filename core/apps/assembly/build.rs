//! `--version` names the commit this binary was built from (`ASSEMBLY_BUILD`: short hash and commit
//! date), so a fresh build never shows a stale hand-written label. Without git (a source tarball) it
//! falls back to the engine's `ASSEMBLY_BUILD_ID` in main.rs.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8(out.stdout).ok()?.trim().to_string()).filter(|s| !s.is_empty())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Rebuilt label after every commit or checkout in this working tree.
    for p in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", p]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Same as the app (apps/assembly-pro/build.rs): delay-load Media Foundation so the CLI starts on
        // Windows "N" editions, which lack mfplat.dll unless the Media Feature Pack is installed.
        println!("cargo:rustc-link-arg-bin=assembly=/DELAYLOAD:mfplat.dll");
        println!("cargo:rustc-link-arg-bin=assembly=delayimp.lib");
        if let Err(e) = version_resource() {
            if std::env::var_os("ASSEMBLY_REQUIRE_WINRES").is_some() {
                panic!("embedding the Windows version resource failed: {e}");
            }
            println!("cargo:warning=assembly.exe built without version info: {e}");
        }
    }
    if let (Some(hash), Some(date)) = (git(&["rev-parse", "--short=8", "HEAD"]), git(&["show", "-s", "--format=%cs", "HEAD"])) {
        println!("cargo:rustc-env=ASSEMBLY_BUILD={hash} {date}");
    }
}

/// Windows (msvc): VERSIONINFO + icon for `assembly.exe` (Explorer > Properties > Details). The .rc is
/// compiled by `ASSEMBLY_LLVM_RC` (llvm-rc, cross builds from macOS / Linux) or else `rc.exe` (a
/// Windows developer prompt); lld-link and link.exe both take the `.res` as an input.
fn version_resource() -> Result<(), String> {
    println!("cargo:rerun-if-env-changed=ASSEMBLY_LLVM_RC");
    println!("cargo:rerun-if-env-changed=ASSEMBLY_REQUIRE_WINRES");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("no OUT_DIR")?);
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").ok_or("no CARGO_MANIFEST_DIR")?);
    let icon = manifest.join("../../assets/app-icon/assembly-pro.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let v = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let (major, minor, patch) = (v("CARGO_PKG_VERSION_MAJOR"), v("CARGO_PKG_VERSION_MINOR"), v("CARGO_PKG_VERSION_PATCH"));
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let text = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "ProductName", "Assembly Pro Engine"
      VALUE "FileDescription", "Assembly Pro Engine command line (Windows beta, untested)"
      VALUE "LegalCopyright", "Copyright (c) the Assembly Pro Engine contributors. AGPL-3.0-only."
      VALUE "OriginalFilename", "assembly.exe"
      VALUE "InternalName", "assembly"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = icon.display().to_string().replace('\\', "\\\\"),
    );
    let (rc_path, res_path) = (out.join("assembly.rc"), out.join("assembly.res"));
    std::fs::write(&rc_path, text).map_err(|e| e.to_string())?;
    let status = match std::env::var_os("ASSEMBLY_LLVM_RC") {
        // dash options and "--": on macOS a "/Users/..." path would read as an option
        Some(rc) => Command::new(rc).args(["-nologo", "-no-preprocess", "-fo"]).arg(&res_path).arg("--").arg(&rc_path).status(),
        None => Command::new("rc.exe").args(["/nologo", "/fo"]).arg(&res_path).arg(&rc_path).status(),
    }
    .map_err(|e| format!("resource compiler: {e} (set ASSEMBLY_LLVM_RC to llvm-rc when cross-compiling)"))?;
    if !status.success() {
        return Err(format!("resource compiler failed ({status})"));
    }
    println!("cargo:rustc-link-arg-bin=assembly={}", res_path.display());
    Ok(())
}
