"""Join the signed APK to the immutable artifacts of the main push at the v2.7.0 commit.
The public binary diff contains only the changes made by Android apksigner.
The signer key never enters this checkout or the Actions runner.
"""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import zipfile

BUILD = 51855026839
SOURCE = "8478e23089089b95cc783c831725a04a082bb4d6"
TAG = "v2.7.0"
REPO = "CorbetQ/DockPilot"
CERT = "f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24"
SIGNED = "48d3163c4ea57cf466a8ea1fa65b44752ac5ca9b9ceadf2ab711b2dec3dfe60e"
FILES = {
    "desktop": (17875494306, "54c23455d80419a9d574ada1ca67d7363ef8f950085166cc5dac6b6eb5cd1054"),
    "agent-x86_64": (17875622668, "5c66234a033a01f1a5b3c3902dff90a263f2e09756f5121980674069246c0383"),
    "agent-aarch64": (17875318008, "45b56994ca4cce441333d1bfd3e50cf5389a2b88e0f26e637fd7d842c3096a5a"),
    "unsigned-android": (17875631649, "1d5f69170399e69568083371cbd250598e4f684a7f8f39ff2604aaa5e6f63eaa"),
}

def require(condition, message):
    if not condition:
        raise SystemExit(message)

def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def api(endpoint):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{REPO}/{endpoint}"]))

def collect(inputs):
    run = api(f"actions/runs/{BUILD}")
    require(run["head_sha"] == SOURCE and run["event"] == "push"
            and run["head_branch"] == "main" and run["run_number"] == 22
            and run["run_attempt"] == 1 and run["conclusion"] == "success"
            and run["path"] == ".github/workflows/windows-arm64.yml", "Unexpected build")
    require(api("commits/main")["sha"] == SOURCE, "Source branch changed")
    jobs = api(f"actions/runs/{BUILD}/attempts/1/jobs")["jobs"]
    passed = {j["name"] for j in jobs if j["conclusion"] == "success"}
    require({"preflight", "Android ARM64", "desktop", "agent (ubuntu-24.04, x86_64)",
             "agent (ubuntu-24.04-arm, aarch64)"} <= passed, "Incomplete builds or tests")
    for name, (identifier, digest) in FILES.items():
        resource = f"actions/artifacts/{identifier}"
        artifact = api(resource)
        require(artifact["workflow_run"]["id"] == BUILD and artifact["name"] == name
                and not artifact["expired"] and artifact["digest"] == "sha256:" + digest,
                f"Artifact mismatch for {name}")
        with (inputs/(name+".zip")).open("xb") as file:
            subprocess.run(["gh","api",f"repos/{REPO}/{resource}/zip"],stdout=file,check=True)

def assemble(inputs, output):
    app = output/"DockPilot"
    (app/"agents").mkdir(parents=True)
    for name, (_, digest) in FILES.items():
        path = inputs/(name+".zip")
        require(sha(path) == digest, f"Corrupt artifact: {name}")
        with zipfile.ZipFile(path) as archive:
            if name == "desktop":
                for filename in ["DockPilot.exe", "README.md", "Inter-LICENSE.txt",
                                 "Lucide-LICENSE.txt", "SimpleIcons-LICENSE.md",
                                 "agent/observer/launcher", "agent/observer/sshd.conf", "agent/observer/sudoers",
                                 "docs/lecture-seule.md", "docs/veille.md", "docs/restauration.md"]:
                    (app/filename).parent.mkdir(parents=True, exist_ok=True)
                    (app/filename).write_bytes(archive.read(filename))
            elif name.startswith("agent-"):
                filename = "dockpilot-" + name
                (app/"agents"/filename).write_bytes(archive.read(filename))
            else:
                (inputs/"apk").write_bytes(archive.read("unsigned.apk"))
    exe=(app/"DockPilot.exe").read_bytes()
    pe=int.from_bytes(exe[60:64], "little")
    require(exe[:2]==b"MZ" and exe[pe:pe+6]==bytes.fromhex("5045000064aa")
            and sha(app/"DockPilot.exe")=="bf0547eb1c8a5a49ab42abf548ec6a47d298479e286225f94d87f5914aa3ce40",
            "Unexpected Windows ARM64 executable")
    raw_hash = sha(inputs/"apk")
    require(raw_hash == "fd9754e5d21ed4fe46a090195e5d586d752453744150dbf3359cb3d490f0ee51", "Unexpected APK")
    original=(inputs/"apk").read_bytes()
    patch=Path(__file__).resolve().with_name("android-signature.patch")
    subprocess.run(["git","apply","--no-index","-p2",patch],cwd=inputs,check=True)
    apk=output/"DockPilot-Android-ARM64.apk"
    apk.write_bytes((inputs/"apk").read_bytes())
    require(sha(apk) == SIGNED, "Unexpected signed APK")
    import io
    with zipfile.ZipFile(io.BytesIO(original)) as before, zipfile.ZipFile(apk) as after:
        metadata = {"META-INF/MANIFEST.MF", "META-INF/DOCKPILO.SF", "META-INF/DOCKPILO.RSA"}
        require(set(after.namelist()) == set(before.namelist()) | metadata and
                len(set(after.namelist())) == len(after.namelist()) == len(before.namelist()) + 3,
                "Unexpected payload")
        for filename in before.namelist():
            require(before.read(filename)==after.read(filename), f"Payload changed: {filename}")
        for agent in (app/"agents").iterdir():
            require(sha(agent).encode() in exe, "Embedded digest missing in Windows executable")
            require(after.read("assets/agents/"+agent.name)==agent.read_bytes(), "Helper mismatch")
    record = {
        "repository": REPO, "tag": TAG, "source_commit": SOURCE, "build_run": BUILD,
        "build_ref": "refs/heads/main", "build_attempt": 1,
        "artifacts": {n:{"id":i,"archive_sha256":d} for n,(i,d) in FILES.items()},
        "android": {"certificate_sha256": CERT,"unsigned_sha256":raw_hash,
                    "apk_sha256":SIGNED,"versionCode":22,"signing":"external apksigner, verified on GitHub Actions"},
        "windows_unsigned_exe_sha256":sha(app/"DockPilot.exe"),
        "finalization": {"commit":os.environ["GITHUB_SHA"], "ref":os.environ["GITHUB_REF"],
                         "run":int(os.environ["GITHUB_RUN_ID"])}
    }
    (output/"release-source.json").write_text(json.dumps(record,indent=2)+"\n")

if __name__=="__main__":
    require(os.environ["GITHUB_REPOSITORY"] == REPO, "Repository mismatch")
    inputs=Path(os.environ["RUNNER_TEMP"])/"release-inputs"
    inputs.mkdir()
    collect(inputs)
    assemble(inputs, Path("prepared").resolve())
