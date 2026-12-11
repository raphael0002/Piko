//! App and tray icons (resources 1-3), manifest (Common Controls 6 for the setup dialogs,
//! per-monitor DPI) and version details (Task Manager, Settings → Apps, file properties), from
//! Cargo.toml's version. Also the open-source notices Settings ▸ About shows: the release build
//! generates them (cargo-about, into `PIKO_NOTICES`); other builds go without.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let ver = env!("CARGO_PKG_VERSION");
    let v: Vec<&str> = ver.split(['.', '-']).chain(["0", "0", "0"]).take(3).collect();
    let nums = format!("{},{},{},0", v[0], v[1], v[2]);
    let rc = format!(
        r#"1 ICON "{dir}/brand/piko-logo/03-windows-icons/piko-app-gradient.ico"
2 ICON "{dir}/brand/piko-logo/03-windows-icons/piko-tray-light-taskbar.ico"
3 ICON "{dir}/brand/piko-logo/03-windows-icons/piko-tray-dark-taskbar.ico"
1 24 "{dir}/piko.manifest"
1 VERSIONINFO
FILEVERSION {nums}
PRODUCTVERSION {nums}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Piko"
      VALUE "FileDescription", "Piko"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "piko"
      VALUE "LegalCopyright", "Copyright (c) 2026 raphael0002. MIT License"
      VALUE "OriginalFilename", "piko.exe"
      VALUE "ProductName", "Piko"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let notices = std::env::var("PIKO_NOTICES").ok().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    std::fs::write(out_dir.join("notices.txt"), notices).unwrap();
    println!("cargo:rerun-if-env-changed=PIKO_NOTICES");
    let out = out_dir.join("piko.rc");
    std::fs::write(&out, rc).unwrap();
    println!("cargo:rerun-if-changed=piko.manifest");
    println!("cargo:rerun-if-changed=brand/piko-logo/03-windows-icons");
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().expect("embed Piko resources");
}
