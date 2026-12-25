//! Restoration drills never overwrite a mounted path, import an uploaded
//! archive or start services. Only enumerate DockPilot-owned private backups.
use super::*;

const BROKEN: &str = "Sauvegarde incomplète ou modifiée. Aucune reprise autorisée.";
const STALE: &str = "La sauvegarde a changé. Actualisez la liste.";
const EXTERNAL: &str = "Montez un autre système de fichiers chiffré sur /opt/dockpilot/external, privé (0700) et appartenant au compte d’administration.";
const LIMIT: &str = "Délai de contrôle dépassé. La vérification est incomplète.";
const CATALOG_LIMIT: usize = 512;

fn sha(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

/// Only known file names may enter a backup, even if its JSON is altered.
pub(super) fn configuration(dir: &Path) -> Result<BTreeMap<String, String>> {
    let descriptor = dir.join("project.json");
    let mut result = BTreeMap::new();
    if descriptor.try_exists()? {
        let content = read_file(&descriptor)?;
        let project = decode(content.as_bytes())?;
        let n = project["files"].as_array().context(BROKEN)?.len();
        ensure!((1..=16).contains(&n), BROKEN);
        result.insert("project.json".into(), sha(&content));
        for i in 0..n {
            let name = format!("{i}.yaml");
            result.insert(name.clone(), sha(&read_file(&dir.join(&name))?));
        }
        if dir.join(".env").try_exists()? {
            result.insert(".env".into(), sha(&read_file(&dir.join(".env"))?));
        }
    }
    Ok(result)
}

fn private(path: &Path, directory: bool) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no preconditions.
    ensure!(
        path.canonicalize()? == path
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0
            && if directory {
                m.is_dir()
            } else {
                m.is_file() && m.nlink() == 1
            },
        BROKEN
    );
    Ok(m)
}

fn external(root: &Path) -> Result<PathBuf> {
    let path = root.join("external");
    let meta = private(&path, true).context(EXTERNAL)?;
    ensure!(meta.dev() != root.metadata()?.dev(), EXTERNAL);
    Ok(path)
}

struct Inventory {
    files: Vec<String>,
    archives: Vec<(String, String)>,
    summary: Value,
    bytes: u64,
    revision: String,
}

impl Inventory {
    fn open(path: &Path, project: bool) -> Result<Self> {
        private(path, true)?;
        let raw = read_file(&path.join("data.json"))?;
        let manifest = decode(raw.as_bytes())?;
        ensure!(
            manifest["version"] == 1 && manifest["skipped"].is_u64(),
            BROKEN
        );
        let mut files = vec!["data.json".into(), "data.sha256".into()];
        let mut archives = vec![];
        let mut sums = String::new();
        let mut sources = vec![];
        let rows = manifest["archives"].as_array().context(BROKEN)?;
        ensure!((project || !rows.is_empty()) && rows.len() <= 1024, BROKEN);
        for (i, entry) in rows.iter().enumerate() {
            let name = format!("data-{:03}.tar", i + 1);
            let digest = text(&entry["sha256"]);
            let m = private(&path.join(&name), false)?;
            ensure!(
                entry["file"] == name
                    && entry["bytes"] == m.len()
                    && m.len() >= 1024
                    && digest.len() == 64
                    && valid_id(digest)
                    && !items(&entry["mounts"]).is_empty(),
                BROKEN
            );
            for mount in items(&entry["mounts"]) {
                if sources.len() < 32 {
                    let short = |v: &Value| {
                        text(v)
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(96)
                            .collect::<String>()
                    };
                    sources.push(format!(
                        "data-{:03} · {} → {}",
                        i + 1,
                        short(&mount["container"]),
                        short(&mount["destination"])
                    ));
                }
            }
            sums.push_str(&format!("{digest}  {name}\n"));
            files.push(name.clone());
            archives.push((name, digest.into()));
        }
        let config = configuration(path)?;
        ensure!(project == config.contains_key("project.json"), BROKEN);
        // Old copies only carried hashes for the data, not for the YAML/.env.
        let legacy = project && manifest.get("configuration").is_none();
        if !legacy {
            ensure!(
                manifest["configuration"] == json!(config)
                    || !project && manifest.get("configuration").is_none(),
                BROKEN
            );
            for (file, hash) in &config {
                sums.push_str(&format!("{hash}  {file}\n"));
            }
        }
        files.extend(config.keys().cloned());
        sums.push_str(&format!("{}  data.json\n", sha(&raw)));
        ensure!(read_file(&path.join("data.sha256"))? == sums, BROKEN);
        let mut bytes = 0u64;
        for file in &files {
            bytes = bytes
                .checked_add(private(&path.join(file), false)?.len())
                .context(BROKEN)?;
        }
        ensure!(fs::read_dir(path)?.count() == files.len(), BROKEN);
        let revision = sha(&format!("{sums}{}", serde_json::to_string(&config)?));
        let summary = json!({"sources":sources,"count":archives.len(),"legacy":legacy,
            "skipped":manifest["skipped"],"revision":revision,"bytes":bytes});
        Ok(Self {
            files,
            archives,
            summary,
            bytes,
            revision,
        })
    }

    fn verify(&self, path: &Path, until: Instant) -> Result<()> {
        for (file, digest) in &self.archives {
            stream::verify(&path.join(file), digest, until)?;
        }
        Ok(())
    }
}

fn valid_name(name: &str, project: bool) -> bool {
    let Some(suffix) = name
        .strip_prefix("update-")
        .or_else(|| project.then(|| name.strip_prefix("migration-")).flatten())
    else {
        return false;
    };
    let suffix = if project {
        suffix
    } else {
        let Some((id, s)) = suffix.split_once('-') else {
            return false;
        };
        if id.len() != 12 || !valid_id(id) {
            return false;
        }
        s
    };
    suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn catalog(root: &Path, source: &str, rows: &mut Vec<Value>) -> Result<()> {
    let state = root.join("state");
    let mut folders = vec![("".to_owned(), root.join("backups"))];
    if state.try_exists()? {
        protected_dir(&state)?;
        for project in fs::read_dir(&state)? {
            let project = project?;
            let group = project.file_name().to_string_lossy().to_string();
            if valid_files(&group, &[]) && project.file_type()?.is_dir() {
                folders.push((group, project.path()));
            }
        }
    }
    for (group, dir) in folders {
        if !dir.try_exists()? {
            continue;
        }
        protected_dir(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().to_string();
            let project = !group.is_empty();
            if !valid_name(&id, project) || !entry.file_type()?.is_dir() {
                continue;
            }
            ensure!(
                rows.len() < CATALOG_LIMIT,
                "Plus de 512 sauvegardes. Vérifiez la rétention sur le serveur."
            );
            let mut row = Inventory::open(&entry.path(), project)
                .map_or_else(|_| json!({"broken":true}), |idx| idx.summary);
            row["source"] = json!(source);
            row["id"] = json!(id);
            row["project"] = json!(group);
            row["modified"] = json!(entry.metadata()?.mtime());
            rows.push(row);
        }
    }
    Ok(())
}

fn list(root: &Path, message: String) -> Result<Value> {
    let mut rows = Vec::new();
    catalog(root, "local", &mut rows)?;
    let mounted = external(root).ok();
    if let Some(path) = mounted.as_ref() {
        catalog(path, "external", &mut rows)?;
    }
    rows.sort_by(|a, b| b["modified"].as_i64().cmp(&a["modified"].as_i64()));
    Ok(json!({"archives":rows,"external":mounted.is_some(),"message":message}))
}

fn folder(root: &Path, group: &str, create: bool) -> Result<PathBuf> {
    let parent = if group.is_empty() {
        root.join("backups")
    } else {
        root.join("state")
    };
    let dir = parent.join(group);
    for path in [&parent, &dir] {
        ensure!(create || path.try_exists()?, STALE);
        protected_dir(path)?;
    }
    Ok(dir)
}

fn transfer(src: &Path, dest: &Path, files: &[String], until: Instant) -> Result<()> {
    let mut buf = vec![0; MIB];
    for file in files {
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(src.join(file))?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest.join(file))?;
        loop {
            ensure!(Instant::now() < until, LIMIT);
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            ensure!(fs2::available_space(dest)? >= RESERVE + n as u64, SPACE);
            out.write_all(&buf[..n])?;
        }
        out.sync_all()?;
    }
    File::open(dest)?.sync_all()?;
    Ok(())
}

fn export(src: &Path, dest: &Path, project: bool, index: &Inventory, until: Instant) -> Result<()> {
    ensure!(
        !dest.try_exists()?,
        "Une copie externe de ce nom existe déjà."
    );
    let dir = dest.parent().context(EXTERNAL)?;
    ensure!(
        fs2::available_space(dir)? >= index.bytes.saturating_add(RESERVE),
        SPACE
    );
    let temp = tempfile::Builder::new()
        .prefix(".export-")
        .tempdir_in(dir)?;
    fs::set_permissions(temp.path(), Permissions::from_mode(0o700))?;
    transfer(src, temp.path(), &index.files, until)?;
    let copy = Inventory::open(temp.path(), project)?;
    ensure!(copy.revision == index.revision, BROKEN);
    copy.verify(temp.path(), until)?;
    fs::rename(temp.path(), dest)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn retire(src: &Path, dest: &Path, project: bool, index: &Inventory, until: Instant) -> Result<()> {
    // Deletion is deliberately one named, already-exported copy at a time.
    let other =
        Inventory::open(dest, project).context("La copie externe vérifiable est obligatoire.")?;
    ensure!(other.revision == index.revision, BROKEN);
    other.verify(dest, until)?;
    ensure!(
        Inventory::open(src, project)?.revision == index.revision,
        STALE
    );
    for name in &index.files {
        fs::remove_file(src.join(name))?;
    }
    fs::remove_dir(src)?;
    Ok(())
}

fn unpack(path: &Path, dir: &Path, until: Instant) -> Result<()> {
    // Reject links and special files before extraction. No path, command
    // or tar option from the request is passed through to the extractor.
    let mut list = Command::new("tar")
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .args([
            "--list",
            "--verbose",
            "--numeric-owner",
            "--quoting-style=escape",
            "--file",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut reader = list.stdout.take().context(BROKEN)?;
    let listing = thread::spawn(move || -> Result<bool> {
        let mut buf = [0; 65536];
        let mut start = true;
        let mut seen = false;
        loop {
            let count = reader.read(&mut buf)?;
            if count == 0 {
                return Ok(seen && start);
            }
            for &byte in &buf[..count] {
                if start && !matches!(byte, b'-' | b'd' | b'h') {
                    return Ok(false);
                }
                seen = true;
                start = byte == b'\n';
            }
        }
    });
    let status = loop {
        if let Some(status) = list.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = list.kill();
            let _ = list.wait();
            bail!(LIMIT)
        }
        thread::sleep(Duration::from_millis(25));
    };
    ensure!(
        listing.join().map_err(|_| anyhow!(BROKEN))??,
        "Lien symbolique ou entrée spéciale. Restauration automatique refusée. Examinez l’archive dans un environnement isolé."
    );
    ensure!(status.success(), BROKEN);
    let secs = until.saturating_duration_since(Instant::now()).as_secs();
    ensure!(secs > 0, LIMIT);
    execute(
        Command::new("tar")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args([
                "--extract",
                "--no-same-owner",
                "--no-same-permissions",
                "--no-overwrite-dir",
                "--no-acls",
                "--no-xattrs",
                "--no-selinux",
                "--file",
            ])
            .arg(path)
            .current_dir(dir),
        secs,
    )
    .context("Impossible d’extraire une copie de contrôle isolée.")?;
    Ok(())
}

fn inspect_restored(dir: &Path, probe: &str, sqlite: bool) -> Result<&'static str> {
    if probe.is_empty() {
        ensure!(!sqlite, "Indiquez le fichier SQLite à contrôler.");
        return Ok("Vérifiez les données attendues avant usage.");
    }
    ensure!(
        probe.len() <= 1024
            && !probe.contains(char::is_control)
            && probe.split('/').all(|c| !matches!(c, "" | "." | ".."))
            && probe.split_once('/').is_some_and(|(part, _)| part
                .strip_prefix("data-")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))),
        "Indiquez un chemin relatif dans la copie, par exemple data-001/photos.db."
    );
    let path = dir.join(probe);
    let m = fs::symlink_metadata(&path).context("Le fichier attendu est absent de la copie.")?;
    ensure!(
        m.is_file() && m.len() > 0 && path.canonicalize()? == path,
        "Fichier attendu vide ou non standard."
    );
    if !sqlite {
        return Ok("Le fichier attendu est présent et non vide.");
    }
    use rusqlite::{Connection, OpenFlags};
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags)
        .context("Ouverture en lecture seule de la copie SQLite impossible.")?;
    db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")?;
    let result = db.query_row("PRAGMA integrity_check(1)", [], |row| {
        row.get::<_, String>(0)
    });
    ensure!(
        result.is_ok_and(|s| s == "ok"),
        "Le contrôle d’intégrité SQLite a échoué. Vérifiez le fichier et sa version."
    );
    Ok("Contrôle d’intégrité SQLite réussi sur la copie.")
}

fn restore(
    root: &Path,
    src: &Path,
    index: &Inventory,
    p: &Value,
    until: Instant,
) -> Result<String> {
    ensure!(!index.archives.is_empty(), "Aucun volume archivé à tester.");
    let parent = root.join("recovery");
    protected_dir(&parent)?;
    ensure!(
        fs2::available_space(&parent)? >= index.bytes.saturating_add(RESERVE),
        SPACE
    );
    let temp = tempfile::Builder::new()
        .prefix("test-")
        .tempdir_in(&parent)?;
    fs::set_permissions(temp.path(), Permissions::from_mode(0o700))?;
    for (file, _) in &index.archives {
        let dir = temp.path().join(file.trim_end_matches(".tar"));
        protected_dir(&dir)?;
        unpack(&src.join(file), &dir, until)?;
        ensure!(fs2::available_space(&parent)? >= RESERVE, SPACE);
    }
    let result = inspect_restored(temp.path(), text(&p["probe"]), p["sqlite"] == true)?;
    let path = temp.keep();
    Ok(format!(
        "Copie isolée dans {}. {result} Les services et volumes d’origine restent intacts. Supprimez cette copie de test sur le serveur après contrôle.",
        path.display()
    ))
}

pub(in crate::docker::compose) fn handle(root: &Path, p: &Value) -> Result<Value> {
    let action = text(&p["action"]);
    if action == "list" && !root.try_exists()? {
        return Ok(json!({"archives":[]}));
    }
    ensure!(root.try_exists()?, STALE);
    protected_dir(root)?;
    let lock = File::open(root)?;
    FileExt::try_lock_exclusive(&lock)
        .context("Une autre opération sur les sauvegardes est en cours.")?;
    let result = run_locked(root, p, action);
    // Unlock explicitly even if a concurrent fork briefly inherited the file.
    let _ = FileExt::unlock(&lock);
    result
}

fn run_locked(root: &Path, p: &Value, action: &str) -> Result<Value> {
    if action == "list" {
        return list(root, String::new());
    }
    let id = text(&p["id"]);
    let group = text(&p["project"]);
    let project = !group.is_empty();
    let local = p["source"] == "local";
    ensure!(
        (local || p["source"] == "external")
            && (!project || valid_files(group, &[]))
            && valid_name(id, project)
            && matches!(action, "verify" | "restore" | "export" | "retire"),
        STALE
    );
    let origin = if local { root.into() } else { external(root)? };
    let src = folder(&origin, group, false)?.join(id);
    let index = Inventory::open(&src, project).context(BROKEN)?;
    ensure!(p["revision"] == index.revision, STALE);
    let until = Instant::now() + Duration::from_secs(5 * 3600);
    index.verify(&src, until)?;
    let message = match action {
        "verify" => format!(
            "{id} · sommes SHA-256 des données vérifiées. Vérifiez aussi que l’application peut les relire."
        ),
        "restore" => restore(root, &src, &index, p, until)?,
        "export" if local && p["confirm"] == id => {
            let dest = folder(&external(root)?, group, true)?.join(id);
            export(&src, &dest, project, &index, until)?;
            format!("Copie externe vérifiée dans {}.", dest.display())
        }
        "retire" if local && p["confirm"] == id => {
            let dest = folder(&external(root)?, group, false)?.join(id);
            retire(&src, &dest, project, &index, until)?;
            format!("Copie locale {id} retirée. Copie externe vérifiée et conservée.")
        }
        _ => bail!("Confirmez précisément la copie locale à traiter."),
    };
    Ok(list(root, message.clone()).unwrap_or_else(|_| json!({"message":message,"refresh":true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Fixture {
        root: tempfile::TempDir,
        dir: PathBuf,
        live: PathBuf,
        request: Value,
    }

    fn fixture(project: bool, link: bool) -> Result<Fixture> {
        let root = tempfile::tempdir()?;
        let live = root.path().join("live");
        fs::create_dir(&live)?;
        let db = rusqlite::Connection::open(live.join("photos.sqlite"))?;
        db.execute_batch("CREATE TABLE photos(id INTEGER); INSERT INTO photos VALUES(4);")?;
        drop(db);
        if link {
            symlink("../other", live.join("link"))?
        }
        let (group, id) = if project {
            ("photos", "migration-ABC123")
        } else {
            ("", "update-fedcba123456-aBC123")
        };
        let state = folder(root.path(), group, true)?;
        let dir = state.join(id);
        protected_dir(&dir)?;
        let info = json!({"Name":"/photos","Mounts":[{"Type":"bind","RW":true,"Source":live,"Destination":"/app"}]});
        if project {
            write_file(
                &dir.join("project.json"),
                r#"{"files":["/project/compose.yaml"]}"#,
                None,
            )?;
            write_file(&dir.join("0.yaml"), "services: {}", None)?;
            write_file(&dir.join(".env"), "SECRET=fake", None)?;
        }
        plan(&[info], &state)?.save(&dir)?;
        let result = handle(root.path(), &json!({"action":"list"}))?;
        ensure!(!result.to_string().contains("SECRET"));
        let mut request = result["archives"][0].clone();
        assert_eq!(request["id"], id);
        assert!(request["revision"].is_string());
        request["confirm"] = json!(id);
        request["action"] = json!("verify");
        Ok(Fixture {
            root,
            dir,
            live,
            request,
        })
    }

    #[test]
    fn drill_verifies_expected_sqlite_without_touching_live_data() -> Result<()> {
        for project in [false, true] {
            let mut f = fixture(project, false)?;
            let root = f.root.path();
            let original = fs::read(f.live.join("photos.sqlite"))?;
            handle(root, &f.request)?;
            f.request["action"] = json!("restore");
            f.request["sqlite"] = json!(true);
            for path in [
                "",
                "../live/photos.sqlite",
                "data-001/absent",
                "/etc/passwd",
                "data-001/../.env",
            ] {
                f.request["probe"] = json!(path);
                assert!(handle(root, &f.request).is_err());
                assert_eq!(fs::read_dir(root.join("recovery"))?.count(), 0);
            }
            f.request["probe"] = json!("data-001/photos.sqlite");
            let result = handle(root, &f.request)?;
            assert!(text(&result["message"]).contains("SQLite réussi"));
            let copy = fs::read_dir(root.join("recovery"))?
                .next()
                .unwrap()?
                .path()
                .join("data-001/photos.sqlite");
            assert_eq!(fs::read(&copy)?, original);
            fs::write(&copy, "changed")?;
            assert_eq!(fs::read(f.live.join("photos.sqlite"))?, original);
        }
        Ok(())
    }

    #[test]
    fn changed_archive_metadata_links_and_secret_files_fail_closed() -> Result<()> {
        let mut f = fixture(true, true)?;
        let root = f.root.path();
        f.request["action"] = json!("restore");
        let failure = handle(root, &f.request).unwrap_err();
        assert!(failure.to_string().contains("Lien symbolique"));
        f.request["action"] = json!("verify");
        handle(root, &f.request)?;
        let mut bad = f.request.clone();
        bad["revision"] = json!("stale");
        assert!(handle(root, &bad).is_err());
        bad = f.request.clone();
        bad["id"] = json!("../migration-ABC123");
        assert!(handle(root, &bad).is_err());
        fs::write(f.dir.join(".env"), "changed")?;
        assert!(handle(root, &f.request).is_err());
        fs::write(f.dir.join(".env"), "SECRET=fake")?;
        handle(root, &f.request)?;
        fs::remove_file(f.dir.join("data-001.tar"))?;
        assert!(handle(root, &f.request).is_err());
        assert_eq!(
            handle(root, &json!({"action":"list"}))?["archives"][0]["broken"],
            true
        );
        Ok(())
    }

    #[test]
    fn local_retention_requires_a_second_matching_verified_copy() -> Result<()> {
        let mut f = fixture(true, false)?;
        let root = f.root.path();
        let other = root.join("external");
        protected_dir(&other)?;
        f.request["action"] = json!("export");
        assert!(
            handle(root, &f.request).is_err(),
            "same disk mistaken for separate storage"
        );
        f.request["action"] = json!("retire");
        assert!(handle(root, &f.request).is_err());
        let index = Inventory::open(&f.dir, true)?;
        let until = Instant::now() + Duration::from_secs(30);
        let copy = other.join("saved");
        export(&f.dir, &copy, true, &index, until)?;
        assert!(export(&f.dir, &copy, true, &index, until).is_err());
        let path = copy.join("data-001.tar");
        let original = fs::read(&path)?;
        fs::write(&path, vec![0; original.len()])?;
        assert!(retire(&f.dir, &copy, true, &index, until).is_err());
        assert!(f.dir.join("data.json").exists());
        fs::write(&path, &original)?;
        retire(&f.dir, &copy, true, &index, until)?;
        assert!(!f.dir.exists());
        Inventory::open(&copy, true)?.verify(&copy, until)?;
        Ok(())
    }
}
