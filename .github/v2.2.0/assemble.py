"""Join the signed APK to the immutable artifacts of the v2.2.0 push.
The public binary diff contains only the changes made by Android apksigner.
The signer key never enters this checkout or the Actions runner.
"""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import zipfile

BUILD = 51662739117
SOURCE = "7c41db4106d6272ce27c63c808e8cf83c86439db"
TAG = "v2.2.0"
REPO = "CorbetQ/DockPilot"
CERT = "f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24"
SIGNED = "c024b46c4b5f665304813fa549d5850e08f4fa8937bf9f2d70127280d08c3064"
FILES = {
    "desktop": (17798503838, "6ce1a0730a451daa4dea02df1109d4786fd219286d480f1e28bd6bacba1eaaf4"),
    "agent-x86_64": (17799533258, "c67847b8572b349dc5fce376dab5b67d1a03da7e90262d21d7db1098f36979ba"),
    "agent-aarch64": (17797799953, "716dec419590611dca45afd785c538dba772e782da4be6a86b023d707edee413"),
    "unsigned-android": (17800745102, "68e8b8a0bb10cc8514230e410f27c295a16e629dab834d0395b212a29ff911dc"),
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
            and run["head_branch"] == TAG and run["run_number"] == 12
            and run["path"] == ".github/workflows/windows-arm64.yml", "Unexpected build")
    require(api(f"commits/tags/{TAG}")["sha"] == SOURCE, "Tag changed")
    jobs = api(f"actions/runs/{BUILD}/attempts/2/jobs")["jobs"]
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
    raw_hash = sha(inputs/"apk")
    require(raw_hash == "0540b602575d157a467ee2c16c737c5245f9c7978fe2d3e8f83d8842a9f67726", "Unexpected APK")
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
        "artifacts": {n:{"id":i,"archive_sha256":d} for n,(i,d) in FILES.items()},
        "android": {"certificate_sha256": CERT,"unsigned_sha256":raw_hash,
                    "apk_sha256":SIGNED,"versionCode":12,"signing":"external apksigner, verified on GitHub Actions"},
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
