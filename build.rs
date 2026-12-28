use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn esc(p: &PathBuf, base: &PathBuf) -> String {
    let rel = p.strip_prefix(base).unwrap_or(p);
    let bs = char::from(92u8);
    let quote = char::from(34u8);
    let mut out = String::new();
    for c in rel.to_string_lossy().chars() {
        if c == bs || c == quote {
            out.push(bs);
        }
        out.push(c);
    }
    out
}

fn version_block(version: &str, numeric: &str, description: &str, internal: &str, original: &str) -> String {
    format!(
        r#"1 VERSIONINFO
FILEVERSION {num}
PRODUCTVERSION {num}
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Jianying Export Patch"
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{internal}"
      VALUE "OriginalFilename", "{original}"
      VALUE "ProductName", "Jianying Export Patch"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        num = numeric,
        version = version,
        description = description,
        internal = internal,
        original = original,
    )
}

fn compile_rc(name: &str, rc_path: &PathBuf, obj_path: &PathBuf, bin: &str, manifest_dir: &PathBuf) {
    fs::write(rc_path, name).expect("write resource script");
    match Command::new("windres")
        .arg("--input")
        .arg(rc_path)
        .arg("--output")
        .arg(obj_path)
        .arg("--output-format=coff")
        .status()
    {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bin={bin}={}", obj_path.display());
        }
        Ok(status) => {
            println!("cargo:warning=windres failed for {bin} with {status}; resources were not embedded");
        }
        Err(e) => {
            println!("cargo:warning=windres not found for {bin} ({e}); resources were not embedded");
        }
    }
    let _ = manifest_dir;
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=gui.manifest");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let v1 = parts.next().unwrap_or(0);
    let v2 = parts.next().unwrap_or(0);
    let v3 = parts.next().unwrap_or(0);
    let v4 = parts.next().unwrap_or(0);
    let numeric = format!("{v1},{v2},{v3},{v4}");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    // windres 在中文路径下不稳定：先复制到纯 ASCII 的 OUT_DIR 别名再引用。
    let icon = out_dir.join("jep_embed.ico");
    let gui_manifest = out_dir.join("jep_gui_embed.manifest");
    if let Err(e) = fs::copy(manifest_dir.join("assets").join("app.ico"), &icon) {
        println!("cargo:warning=cannot copy icon: {e}");
    }
    if let Err(e) = fs::copy(manifest_dir.join("gui.manifest"), &gui_manifest) {
        println!("cargo:warning=cannot copy GUI manifest: {e}");
    }

    let gui_rc = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
{ver}"#,
        icon = esc(&icon, &manifest_dir),
        manifest = esc(&gui_manifest, &manifest_dir),
        ver = version_block(
            &version,
            &numeric,
            "Jianying Export Patch - native Windows GUI runtime patcher (one-shot, self-updating)",
            "JianyingExportPatchGUI",
            "JianyingExportPatchGUI.exe",
        ),
    );
    compile_rc(
        &gui_rc,
        &out_dir.join("jep_gui.rc"),
        &out_dir.join("jep_gui_resource.o"),
        "JianyingExportPatchGUI",
        &manifest_dir,
    );
}
