//! Trust anchors are in the client executable, never in the writable agents directory.
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
fn check(expected: &str, bytes: &[u8]) -> Result<()> {
    ensure!(
        !bytes.is_empty() && format!("{:x}", Sha256::digest(bytes)) == expected,
        "Agent Linux absent ou différent du client signé. Réinstallez le ZIP complet depuis la release vérifiée."
    );
    Ok(())
}
#[cfg(windows)]
pub fn verify(arch: &str, binary: &[u8]) -> Result<()> {
    check(
        match arch {
            "aarch64" => env!("DOCKPILOT_AGENT_aarch64"),
            "x86_64" => env!("DOCKPILOT_AGENT_x86_64"),
            _ => anyhow::bail!("Architecture non prise en charge."),
        },
        binary,
    )
}
#[test]
fn rejects_swapped_agents_before_upload() {
    for data in [b"arm64", b"amd64"] {
        let expected = format!("{:x}", Sha256::digest(data));
        check(&expected, data).unwrap();
        assert!(check(&expected, b"other").is_err());
        assert!(check("", data).is_err());
    }
}

#[cfg(all(test, windows))]
pub(crate) fn fixture(arch: &str) -> std::io::Result<Vec<u8>> {
    let dir = std::env::var_os("DOCKPILOT_AGENTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/agents")
        });
    std::fs::read(dir.join(format!("dockpilot-agent-{arch}")))
}

#[cfg(all(test, windows))]
#[test]
fn both_embedded_agents_match_before_upload() {
    for arch in ["x86_64", "aarch64"] {
        let mut bytes = fixture(arch).unwrap();
        verify(arch, &bytes).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(verify(arch, &bytes).is_err());
    }
}
