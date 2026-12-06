fn main() {
    #[cfg(target_os = "windows")]
    {
        let ver = env!("CARGO_PKG_VERSION");
        let orig = format!("iShine-Setup-{ver}-x64.exe");
        let manifest = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="{ver}.0" processorArchitecture="amd64" name="iRemote.iShine.Setup" type="win32"/>
  <description>iShine Setup</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="amd64" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>"#
        );
        let mut res = tauri_winres::WindowsResource::new();
        res.set_icon("../../iremote-desktop/src-host-tauri/icons/icon.ico");
        res.set("ProductName", "iShine Setup");
        res.set("FileDescription", "iShine Setup");
        res.set("CompanyName", "iRemote Project");
        res.set("OriginalFilename", &orig);
        res.set_manifest(&manifest);
        res.compile().expect("failed compiling iShine Setup Windows resources");
    }
}
