use semver::Version;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        use sha2::{Digest, Sha256};
        println!("cargo:rerun-if-env-changed=DOCKPILOT_AGENTS");
        let dir = std::env::var_os("DOCKPILOT_AGENTS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "../target/agents".into());
        for arch in ["aarch64", "x86_64"] {
            let path = dir.join(format!("dockpilot-agent-{arch}"));
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = std::fs::read(&path).expect(
                "Compilez les deux agents Linux dans target/agents avant le client Windows",
            );
            assert!(
                bytes.len() >= 20
                    && bytes.starts_with(b"\x7fELF")
                    && bytes[4..6] == [2, 1]
                    && u16::from_le_bytes([bytes[18], bytes[19]])
                        == if arch == "aarch64" { 183 } else { 62 },
                "Architecture de l’agent incorrecte"
            );
            println!(
                "cargo:rustc-env=DOCKPILOT_AGENT_{arch}={:x}",
                Sha256::digest(bytes)
            );
        }
    }
    println!("cargo:rerun-if-env-changed=GITHUB_REF");
    let version = std::env::var("GITHUB_REF")
        .ok()
        .and_then(|reference| {
            let tag = reference.strip_prefix("refs/tags/")?;
            Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()
        })
        .unwrap_or_else(|| Version::parse(env!("CARGO_PKG_VERSION")).unwrap());
    println!("cargo:rustc-env=DOCKPILOT_VERSION={version}");

    #[cfg(windows)]
    {
        use winresource::VersionInfo;
        println!("cargo:rerun-if-changed=../assets/icon.ico");
        let text = version.to_string();
        let mut resource = winresource::WindowsResource::new();
        // Windows stores four unsigned 16-bit integers in VS_FIXEDFILEINFO.
        if let (Ok(major), Ok(minor), Ok(patch)) = (
            u16::try_from(version.major),
            u16::try_from(version.minor),
            u16::try_from(version.patch),
        ) {
            let packed =
                (u64::from(major) << 48) | (u64::from(minor) << 32) | (u64::from(patch) << 16);
            resource
                .set_version_info(VersionInfo::FILEVERSION, packed)
                .set_version_info(VersionInfo::PRODUCTVERSION, packed);
        }
        resource
            .set_icon("../assets/icon.ico")
            .set("ProductName", "DockPilot")
            .set("FileDescription", "DockPilot")
            .set("OriginalFilename", "DockPilot.exe")
            .set("FileVersion", &text)
            .set("ProductVersion", &text)
            .compile()
            .expect("Resources");
    }
}
