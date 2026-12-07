/// What the program asks of Windows when it is built for UI Access: the rights of whoever
/// starts it, as always, and to be let past the wall Windows puts between programs with
/// fewer rights and the input of those with more.
const UI_ACCESS_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="true" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#;

fn main() {
    slint_build::compile("ui/app.slint").expect("the Slint UI should compile");

    // Gives stagehand.exe its icon, which is also what the Presenter Window's mirror
    // shows on the taskbar and in a call's list of windows to share.
    println!("cargo:rerun-if-changed=assets/stagehand.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resources = winresource::WindowsResource::new();
        resources.set_icon("assets/stagehand.ico");
        // Cargo's package name is "stagehand". Everything that is signed is to carry
        // the same product name, and the version, which comes from Cargo, as it is.
        resources.set("ProductName", "Stagehand");
        resources.set("FileDescription", "Stagehand");
        resources.set("CompanyName", "Sundews");
        resources.set(
            "LegalCopyright",
            "Stagehand contributors. MIT and GPL-3.0-only.",
        );
        if std::env::var_os("CARGO_FEATURE_UI_ACCESS").is_some() {
            resources.set_manifest(UI_ACCESS_MANIFEST);
        }
        resources
            .compile()
            .expect("the icon should be built into the program");
    }
}
