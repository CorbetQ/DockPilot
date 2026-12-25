"""Join the signed APK to the immutable artifacts of the main push at the v2.5.0 commit.
The public binary diff contains only the changes made by Android apksigner.
The signer key never enters this checkout or the Actions runner.
"""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import zipfile

BUILD = 51796546237
SOURCE = "793403a2c59ade9827397ebc4e863722ac90219d"
TAG = "v2.5.0"
REPO = "CorbetQ/DockPilot"
CERT = "f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24"
SIGNED = "65b053da463c1f92c3e6599fa375894872a12824f0659fa762bdf16e74768ce4"
FILES = {
    "desktop": (17853171485, "c2f558a654f6490ff52b790a746ed865a297b87e7fb26a581a1f2300730f1432"),
    "agent-x86_64": (17853145862, "a72639a652238e1ea3084f384ec945280b3b98b1220e777bfb049b02553b397e"),
    "agent-aarch64": (17852917846, "29a7ca23fc6bd7b3a37a3f895bd8b83d83ebb4f2ccf291203559521dd9d8fe9b"),
    "unsigned-android": (17853695470, "597219c8d4b8206c6a33f621f6055a3b70d79ef4e3a2bcec95179a900c4348af"),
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
            and run["head_branch"] == "main" and run["run_number"] == 17
            and run["run_attempt"] == 1 and run["conclusion"] == "success"
            and run["path"] == ".github/workflows/windows-arm64.yml", "Unexpected build")
    require(api("commits/main")["sha"] == SOURCE, "Source branch changed")
    jobs = api(f"actions/runs/{BUILD}/attempts/1/jobs")["jobs"]
    passed = {j["name"] for j in jobs if j["conclusion"] == "success"}
    require({"Android ARM64", "desktop", "agent (ubuntu-24.04, x86_64)",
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
                                 "Lucide-LICENSE.txt", "SimpleIcons-LICENSE.md"]:
                    (app/filename).write_bytes(archive.read(filename))
            elif name.startswith("agent-"):
                filename = "dockpilot-" + name
                (app/"agents"/filename).write_bytes(archive.read(filename))
            else:
                (inputs/"apk").write_bytes(archive.read("unsigned.apk"))
    exe=(app/"DockPilot.exe").read_bytes()
    pe=int.from_bytes(exe[60:64], "little")
    require(exe[:2]==b"MZ" and exe[pe:pe+6]==bytes.fromhex("5045000064aa")
            and sha(app/"DockPilot.exe")=="03277eef9ca7e27ad3f4174abb728c05a7a5f7ddf2bab8ad7637e45c4c843d65",
            "Unexpected Windows ARM64 executable")
    raw_hash = sha(inputs/"apk")
    require(raw_hash == "75a8897f82f422f2f56e42f881e69fc298720c76615a2b24474980762774e33e", "Unexpected APK")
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
            require(after.read("assets/agents/"+agent.name)==agent.read_bytes(), "Helper mismatch")
    record = {
        "repository": REPO, "tag": TAG, "source_commit": SOURCE, "build_run": BUILD,
        "build_ref": "refs/heads/main", "build_attempt": 1,
        "artifacts": {n:{"id":i,"archive_sha256":d} for n,(i,d) in FILES.items()},
        "android": {"certificate_sha256": CERT,"unsigned_sha256":raw_hash,
                    "apk_sha256":SIGNED,"versionCode":17,"signing":"external apksigner, verified on GitHub Actions"},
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
