/// Without this, Windows calls the program by the name of its file, "SearchMate.exe".
fn name_the_program(name: &str) {
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.split(['.', '-']).take(3).collect::<Vec<_>>().join(",");
    let text = format!(
        r#"1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
{{
 BLOCK "StringFileInfo" {{ BLOCK "040904b0" {{
  VALUE "FileDescription", "{name}"
  VALUE "ProductName", "SearchMate"
  VALUE "CompanyName", "Arash Shalchian"
  VALUE "FileVersion", "{version}"
  VALUE "ProductVersion", "{version}"
 }} }}
 BLOCK "VarFileInfo" {{ VALUE "Translation", 0x409, 1200 }}
}}
"#
    );
    let file = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("version.rc");
    std::fs::write(&file, text).unwrap();
    embed_resource::compile(&file, embed_resource::NONE).manifest_optional().unwrap();
}
