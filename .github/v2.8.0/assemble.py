"""Join the signed APK to the immutable artifacts of the main push at the v2.8.0 commit.
The public binary diff contains only the changes made by Android apksigner.
The signer key never enters this checkout or the Actions runner.
"""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import zipfile

BUILD = 51926270969
SOURCE = "e0ee51edd84c33f9d864248cb31723e1b2a7df98"
TAG = "v2.8.0"
REPO = "CorbetQ/DockPilot"
CERT = "f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24"
SIGNED = "f0e5cdb7a809568255b3dcca2c687709eaa81145f99d9c8863214c0608057c65"
FILES = {
    "desktop": (17903449571, "93fffe1b8abe2e6a0f59d9395ca7d116cc6f38365a373cf8303d72a56585a3bc"),
    "agent-x86_64": (17903881731, "c255d9f56e878038857ebdeecef8cb3c96af748475409db77136fdbdc966c86e"),
    "agent-aarch64": (17903970920, "c08c0ce4c58138448d20454c58f780f6ba0ec2f0e1585072657fc1942db1aa9d"),
    "unsigned-android": (17903574172, "bf83717d3a15e5300b0135b92cab1cff2acbec1500a61fd9710f6c52e0469321"),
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
            and run["head_branch"] == "main" and run["run_number"] == 26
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
                                 "docs/installation-api.md", "docs/ssh-ou-api.md",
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
            and sha(app/"DockPilot.exe")=="9c0a431c85cc1508b50db29fce27f12f65604758af3dbe442cd04476170b474c",
            "Unexpected Windows ARM64 executable")
    raw_hash = sha(inputs/"apk")
    require(raw_hash == "86a1161b192c8f4281a3325666ba1246195cfe6604da95e41ee4b385be7420cb", "Unexpected APK")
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
                    "apk_sha256":SIGNED,"versionCode":26,"signing":"external apksigner, verified on GitHub Actions"},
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
