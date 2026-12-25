use super::{DOCKER, MIB, Session, run, stream, text};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{path::Path, sync::LazyLock};
use tempfile::NamedTempFile;
use tokio::{fs::File, io::AsyncWriteExt};

pub(super) fn container(p: &Value) -> Result<&str> {
    let id = text(p, "id")?;
    ensure!(
        (12..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_hexdigit()),
        "Identifiant Docker invalide."
    );
    Ok(id)
}

pub(crate) fn redact(raw: &str) -> String {
    static RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        vec![
        (Regex::new(r"\x1B\[[0-?]*[ -/]*[@-~]").unwrap(),""),
        (Regex::new(r"(?s)-----BEGIN [A-Z0-9 -]{0,40}PRIVATE KEY-----.*?(?:-----END [A-Z0-9 -]{0,40}PRIVATE KEY-----|$)").unwrap(),"••••"),
        (Regex::new(r#"(?i)(password|passwd|passphrase|secret|token|api[_-]?key|authorization|cookie|mot de passe)(["']?[ \t]*[:=][ \t]*)[^\r\n]*"#).unwrap(),"${1}${2}••••"),
        (Regex::new(r"(?i)(\bbearer|--password|--token)([ \t]+)[^\s]+").unwrap(),"${1}${2}••••"),
        (Regex::new(r"(:\/\/[^\s:/@]+:)[^\s/@]+@").unwrap(),"${1}••••@"),
    ]
    });
    let mut result = raw.to_owned();
    for (pattern, replacement) in RULES.iter() {
        if let std::borrow::Cow::Owned(next) = pattern.replace_all(&result, *replacement) {
            result = next;
        }
    }
    result
}

pub(super) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// The directory walk runs *inside* the container. NUL separates records so that
// file names may contain newlines. The only user-supplied argument is $1.
const LIST: &str = r#"
[ -r "$1" ] && cd -P "$1" && [ "$PWD" = "$1" ] || exit 44
for f in .[!.]* ..?* *; do
  [ -L "$f" ] && continue
  if [ -d "$f" ]; then
    printf 'd\000%s\000%s\000' 0 "$f"
  elif [ -f "$f" ]; then
    size=$(stat -c %s "./$f" 2>/dev/null || echo -1)
    printf 'f\000%s\000%s\000' "$size" "$f"
  fi
done
exit 0"#;
const READ: &str = r#"
dir=${1%/*}
dir=${dir:-/}
file=./${1##*/}
cd -P "$dir" && [ "$PWD" = "$dir" ] && [ -f "$file" ] && [ ! -L "$file" ] || exit 44
exec cat "$file""#;

fn blocked(name: &str) -> bool {
    matches!(name, "proc" | "sys" | "dev")
}

fn file_command(p: &Value, listing: bool) -> Result<String> {
    let id = container(p)?;
    let path = text(p, "path")?;
    let relative = path.strip_prefix('/').context("Chemin absolu requis.")?;
    ensure!(
        path.len() <= 4096
            && !path.contains('\0')
            && (relative.is_empty()
                || relative
                    .split('/')
                    .all(|segment| !matches!(segment, "" | "." | "..")))
            && !blocked(relative.split('/').next().unwrap_or_default()),
        "Chemin invalide ou accès système désactivé."
    );
    Ok(format!(
        "{DOCKER} exec {id} /bin/sh -c {} dockpilot {}",
        quote(if listing { LIST } else { READ }),
        quote(path)
    ))
}

fn parse(data: &[u8], root: bool) -> Result<Value> {
    let mut parts = data.split(|b| *b == 0);
    let mut entries = vec![];
    while let Some(kind) = parts.next() {
        if kind.is_empty() {
            break;
        }
        let bytes = parts.next().context("Taille de fichier absente.")?;
        let name = parts.next().context("Nom de fichier absent.")?;
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if !matches!(kind, b"d" | b"f")
            || matches!(name, "" | "." | "..")
            || name.contains('/')
            || root && blocked(name)
        {
            continue;
        }
        let size = std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(-1);
        entries.push((kind == b"d", name, size));
        ensure!(entries.len() <= 50_000, "Dossier trop volumineux.");
    }
    entries.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    Ok(Value::Array(
        entries
            .into_iter()
            .map(|(dir, name, size)| json!({"dir":dir,"name":name,"size":size}))
            .collect(),
    ))
}

async fn download(ssh: &Session, cmd: &str, destination: &Path) -> Result<()> {
    ensure!(
        destination.is_absolute(),
        "Fichier de destination invalide."
    );
    let dir = destination
        .parent()
        .context("Dossier de destination invalide.")?;
    // Publish only a complete transfer. Android has no overwrite confirmation.
    let tmp = NamedTempFile::new_in(dir)?;
    let mut file = File::from_std(tmp.reopen()?);
    stream(ssh, cmd, vec![], 8u64 << 30, 900, &mut file).await?;
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    #[cfg(target_os = "android")]
    tmp.persist_noclobber(destination)?;
    #[cfg(not(target_os = "android"))]
    tmp.persist(destination)?;
    Ok(())
}

fn log_request(p: &Value) -> Result<String> {
    let tail = p["tail"].as_u64().unwrap_or(500);
    ensure!((1..=10000).contains(&tail), "Nombre de lignes invalide.");
    let window = match p.get("around") {
        Some(v) => {
            let t = v
                .as_u64()
                .filter(|t| *t >= 300 && *t <= 253402300000)
                .context("Heure de l’incident incorrecte.")?;
            format!(" --since {} --until {}", t - 300, t + 300)
        }
        None => String::new(),
    };
    Ok(format!(
        "{DOCKER} logs --tail {tail}{window} --timestamps {} 2>&1",
        container(p)?
    ))
}
#[test]
fn time_box_is_numeric_and_bounded() {
    let id = "a".repeat(64);
    let request = log_request(&serde_json::json!({"id":id,"around":1000,"tail":10000})).unwrap();
    assert!(request.contains("--since 700 --until 1300"));
    assert!(log_request(&serde_json::json!({"id":id,"around":"10m"})).is_err());
    assert!(log_request(&serde_json::json!({"id":id,"tail":10001})).is_err());
}
pub(super) async fn service(ssh: &Session, op: &str, p: &Value) -> Result<Value> {
    match op {
        "logs" => {
            let cmd = log_request(p)?;
            let data = run(ssh, &cmd, vec![], 8 * MIB, 30).await?;
            Ok(Value::String(redact(&String::from_utf8_lossy(&data))))
        }
        "files" => {
            let data=run(ssh,&file_command(p,true)?,vec![],2*MIB,30).await
                .context("Explorateur indisponible. Vérifiez le chemin, les droits et la présence de /bin/sh dans le conteneur démarré.")?;
            parse(&data, text(p, "path")? == "/")
        }
        "download" => {
            download(
                ssh,
                &file_command(p, false)?,
                Path::new(text(p, "destination")?),
            )
            .await?;
            #[cfg(target_os = "android")]
            return Ok(Value::String(format!(
                "Fichier enregistré dans {}",
                text(p, "destination")?
            )));
            #[cfg(not(target_os = "android"))]
            Ok(Value::Bool(true))
        }
        "preview" => {
            let data = run(ssh, &file_command(p, false)?, vec![], 256 * 1024, 30).await?;
            let unsupported =
                "Aperçu réservé aux fichiers texte UTF-8. Utilisez le téléchargement.";
            ensure!(!data.contains(&0), unsupported);
            Ok(Value::String(redact(
                std::str::from_utf8(&data).context(unsupported)?,
            )))
        }
        _ => bail!("Action inconnue."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_and_redaction() {
        let id = "f042e01babab";
        assert!(file_command(&json!({"id":";echo","path":"/"}), true).is_err());
        for path in [
            "x",
            "/./x",
            "/x/..",
            "/proc/files",
            "/dev",
            "//srv",
            "/sys",
            "/root\0",
        ] {
            assert!(file_command(&json!({"id":id,"path":path}), false).is_err());
        }
        let cmd = file_command(&json!({"id":id,"path":"/o'k ; echo #"}), false).unwrap();
        assert!(cmd.ends_with("dockpilot '/o'\\''k ; echo #'"));
        let data = parse(
            b"f\x002\x00hi\n!\x00d\x000\x00proc\x00d\x000\x00abc\x00",
            true,
        )
        .unwrap();
        assert_eq!(
            data,
            json!([{"name":"abc","dir":true,"size":0},{"name":"hi\n!","size":2,"dir":false}])
        );
        assert_eq!(
            redact("TOKEN=x\nhttp://u:p@site\n\x1b[31mOK\x1b[0m\n"),
            "TOKEN=••••\nhttp://u:••••@site\nOK\n"
        );
    }
}
