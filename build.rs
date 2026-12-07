//! App icon, manifest (Common Controls 6 for the setup dialogs, per-monitor DPI) and version
//! details (Task Manager, Settings → Apps, file properties), from Cargo.toml's version.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let ver = env!("CARGO_PKG_VERSION");
    let v: Vec<&str> = ver.split(['.', '-']).chain(["0", "0", "0"]).take(3).collect();
    let nums = format!("{},{},{},0", v[0], v[1], v[2]);
    let rc = format!(
        r#"1 ICON "{dir}/brand/islet-logo/digital/islet-app-icon.ico"
1 24 "{dir}/perch.manifest"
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
      VALUE "CompanyName", "Perch"
      VALUE "FileDescription", "Perch"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "perch"
      VALUE "LegalCopyright", "Copyright (c) Perch"
      VALUE "OriginalFilename", "perch.exe"
      VALUE "ProductName", "Perch"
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
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("perch.rc");
    std::fs::write(&out, rc).unwrap();
    println!("cargo:rerun-if-changed=perch.manifest");
    println!("cargo:rerun-if-changed=brand/islet-logo/digital/islet-app-icon.ico");
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().expect("embed Perch resources");
}
