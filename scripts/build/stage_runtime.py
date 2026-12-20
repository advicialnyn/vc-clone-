"""The Python runtimes of the Mac App Store build, made ahead of time with setup's own pins: dist/mas-runtime/.

engine/ is a whole Python prefix. Every other model's prefix keeps only what differs from engine and finds the rest
through base.pth, one relative line, so the tree can lie anywhere. Run: python3 scripts/build/stage_runtime.py
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.request
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(os.environ.get("MAS_RUNTIME", ROOT / "dist" / "mas-runtime"))
WORK = ROOT / "dist" / "mas-src" / "runtime"
STUBS = Path(__file__).with_name("stubs")
# Every model environment of setup but engine itself.
OVERLAYS = ("holos", "chatterbox", "voxcpm", "zonos", "dots", "qwen")
# Chatterbox's Gradio demo and Stanza's evaluation use these, Mimvox neither. GPL: g2p_en only names distance;
# pykakasi is replaced by a stub.
DROPPED = {"gradio", "gradio-client", "udtools", "udapi", "pip", "distance", "pykakasi"}
# aiohttp and fastapi use it only when it is there; Applio needs neither path.
APPLIO_UNUSED = {"orjson"}
# What the stubs of the same name stand on.
STUB_NEEDS = {"chatterbox": ["sudachipy==0.7.0", "sudachidict-core==20261015"]}
# Their macOS wheels need macOS 15; built here from source for 14.
FROM_SOURCE = ("orjson",)
SITECUSTOMIZE = ROOT / "scripts/build/sandbox_sitecustomize.py"
# What Apple's scan finds as a private URL scheme; CPython's --with-app-store-compliance takes it out the same way.
ITMS = re.compile(r"""\s*['"]itms-services['"],?""")
LS_NAMES = re.compile(
    rb"_LS(ApplicationCheckIn|GetCurrentApplicationASN|SetApplicationInformationItem|"
    rb"SetApplicationLaunchServicesServerConnectionStatus)\0"
)


def load_setup() -> ModuleType:
    spec = importlib.util.spec_from_file_location("mimvox_setup", ROOT / "tools" / "setup" / "setup.py")
    assert spec
    assert spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules["mimvox_setup"] = module
    spec.loader.exec_module(module)
    return module


def run(*cmd: object, cwd: Path | None = None, env: dict[str, str] | None = None) -> str:
    print("+", " ".join(str(c) for c in cmd)[:300], flush=True)
    done = subprocess.run(
        [str(c) for c in cmd], cwd=cwd, env={**os.environ, **(env or {})}, check=True, capture_output=True, text=True
    )
    return done.stdout


def canonical(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def python_home(version: str) -> Path:
    found = Path(run("uv", "python", "find", "--managed-python", version).strip())
    return found.resolve().parents[1]


def new_prefix(name: str, version: str) -> Path:
    prefix = OUT / name
    shutil.copytree(python_home(version), prefix, symlinks=True)
    return prefix


def site(prefix: Path) -> Path:
    return next((prefix / "lib").glob("python3.*/site-packages"))


def python(prefix: Path) -> Path:
    return next(p for p in (prefix / "bin").glob("python3.*") if re.fullmatch(r"python3\.\d+", p.name))


def install(prefix: Path, args: list[str], cwd: Path) -> None:
    run("uv", "pip", "install", "--python", python(prefix), "--break-system-packages", *args, cwd=cwd)


def dists(site_dir: Path) -> dict[str, tuple[str, Path]]:
    """Each installed distribution: its canonical name, version and .dist-info folder."""
    out = {}
    for info in site_dir.glob("*.dist-info"):
        meta = (info / "METADATA").read_text(encoding="utf-8", errors="replace")
        name = re.search(r"^Name: (.+)$", meta, re.MULTILINE)
        version = re.search(r"^Version: (.+)$", meta, re.MULTILINE)
        if name and version:
            out[canonical(name.group(1).strip())] = (version.group(1).strip(), info)
    return out


def remove_dist(site_dir: Path, info: Path) -> None:
    record = info / "RECORD"
    if record.is_file():
        for line in record.read_text(encoding="utf-8").splitlines():
            path = (site_dir / line.split(",")[0]).resolve()
            if path.is_file() or path.is_symlink():
                path.unlink()
            # uv's --compile-bytecode writes .pyc files that RECORD does not name.
            if path.suffix == ".py":
                for pyc in (path.parent / "__pycache__").glob(f"{path.stem}.*.pyc"):
                    pyc.unlink()
    shutil.rmtree(info, ignore_errors=True)
    for folder in sorted((p for p in site_dir.rglob("*") if p.is_dir()), key=lambda p: -len(p.parts)):
        if not any(folder.iterdir()):
            folder.rmdir()


def keep_only_differences(overlay: Path, base: Path) -> None:
    own, shared = site(overlay), dists(site(base))
    for name, (version, info) in dists(own).items():
        if shared.get(name, ("",))[0] == version:
            remove_dist(own, info)
    rel = os.path.relpath(site(base), own)
    (own / "base.pth").write_text(rel + "\n", encoding="utf-8")


def drop_unused(prefix: Path, also: frozenset[str] | set[str] = frozenset()) -> None:
    own = site(prefix)
    for name, (_version, info) in dists(own).items():
        if name in DROPPED | also:
            remove_dist(own, info)
    lib = next((prefix / "lib").glob("python3.*"))
    for name in ("ensurepip", "test", "idlelib", "tkinter", "turtledemo", "lib2to3"):
        shutil.rmtree(lib / name, ignore_errors=True)
    shutil.rmtree(prefix / "include", ignore_errors=True)
    shutil.rmtree(prefix / "share", ignore_errors=True)
    # Tk names a private AppKit notification and pyarrow's S3 part private CommonCrypto calls; Mimvox uses neither.
    for pattern in (
        "lib/libtcl*",
        "lib/tcl9*",
        "lib/tk9*",
        "lib/itcl*",
        "lib/thread*",
        "lib/python3.*/lib-dynload/_tkinter*",
    ):
        for path in prefix.glob(pattern):
            shutil.rmtree(path) if path.is_dir() else path.unlink()
    for path in [*own.glob("pyarrow/libarrow_s3*"), *own.glob("pyarrow/_s3fs*")]:
        path.unlink()
    for path in list(prefix.rglob("*")):
        if path.is_symlink() or not path.exists():
            continue
        gone = path.suffix == ".a" or path.name == "protoc" or path.name.startswith("protoc-")
        gone |= path.is_dir() and path.name == "tests" and "site-packages" in path.parts
        gone |= path.is_dir() and path.name in ("include", "share") and path.parent.name == "torch"
        if path.is_dir() and path.name.startswith("pip") and path.parent == own:
            gone = True
        if gone:
            shutil.rmtree(path) if path.is_dir() else path.unlink()
    # Entry-point scripts name the build folder in their first line; the workers start python itself.
    for script in (prefix / "bin").iterdir():
        if not script.name.startswith("python"):
            shutil.rmtree(script) if script.is_dir() and not script.is_symlink() else script.unlink()


def scipy_with_its_own_blas(prefix: Path, cwd: Path) -> None:
    """App Review refuses scipy's macOS 14 wheel for Accelerate's old BLAS names; the macOS 12 one has OpenBLAS."""
    found = dists(site(prefix)).get("scipy")
    if found is None:
        return
    args = ["--no-deps", "--python-platform", "aarch64-apple-darwin", "--reinstall-package", "scipy"]
    run(
        "uv", "pip", "install", "--python", python(prefix), "--break-system-packages", *args, f"scipy=={found[0]}",
        cwd=cwd, env={"MACOSX_DEPLOYMENT_TARGET": "13.0"},
    )  # fmt: skip


def comply(prefix: Path) -> None:
    for source in prefix.rglob("*.py"):
        text = source.read_bytes()
        if b"itms-services" in text:
            fixed = ITMS.sub("", text.decode("utf-8")).replace("# itms-services", "# itms services")
            source.write_text(fixed, encoding="utf-8")
            for pyc in source.parent.glob(f"__pycache__/{source.stem}.*.pyc"):
                pyc.unlink()
    for lib in prefix.rglob("libtorch_cpu.dylib"):
        lib.write_bytes(LS_NAMES.sub(lambda m: b"_XX" + m.group(1) + b"\0", lib.read_bytes()))


def relocate(prefix: Path) -> None:
    """Take out the absolute path of uv's copy of Python, which nothing needs at run time."""
    lib = next((prefix / "lib").glob("python3.*"))
    home = str(python_home(lib.name.removeprefix("python")))
    for dylib in (prefix / "lib").glob("libpython3.*.dylib"):
        run("install_name_tool", "-id", f"@rpath/{dylib.name}", dylib)
    for data in lib.glob("_sysconfigdata_*.py"):
        data.write_text(data.read_text(encoding="utf-8").replace(home, "/install"), encoding="utf-8")
        for pyc in lib.glob(f"__pycache__/{data.stem}.*.pyc"):
            pyc.unlink()
    for url in prefix.glob("lib/python3.*/site-packages/*.dist-info/direct_url.json"):
        url.unlink()
    # A package built here from source lists its build folder in its bill of materials.
    for bom in prefix.glob("lib/python3.*/site-packages/*.dist-info/sboms/*.json"):
        bom.write_text(bom.read_text(encoding="utf-8").replace(str(Path.home()), "~"), encoding="utf-8")
    # Compiled where they were built, the .pyc files name that folder: compiled again as if in the app.
    for cache in [c for c in prefix.rglob("__pycache__") if c.is_dir()]:
        shutil.rmtree(cache)
    # Some packages carry files that are not Python 3 (templates, old examples): those had no .pyc before either.
    subprocess.run(
        [
            python(prefix),
            "-I",
            "-m",
            "compileall",
            "-q",
            "-f",
            "-j0",
            "-s",
            prefix,
            "-p",
            f"/runtime/{prefix.name}",
            lib,
        ],
        capture_output=True,
        check=False,
    )
    # Built here from source, it names this machine's build folder; crcmod falls back to pure Python.
    for ext in prefix.glob("lib/python3.*/site-packages/crcmod/_crcfunext*.so"):
        ext.unlink()


# ZONOS3's own code, which setup downloads beside its weights; the App Store app carries it and downloads weights only.
ZONOS_CODE = {
    "modeling_zonos3.py": "ef938e3338d3d379ec62cbf3fb5d7d9f3eca5413eac4038d881b342e94c9f812",
    "configuration_zonos3.py": "a2f068eee6e4d4b85afdc219f3e74511026f5d804e5fb5d67223a7add656c0b0",
}


def open_to_readers(tree: Path) -> None:
    """Some downloads arrive readable by their owner only; Apple refuses such a file (error 90255)."""
    for path in tree.rglob("*"):
        if path.is_symlink():
            continue
        mode = path.stat().st_mode
        want = mode | 0o444 | (0o111 if path.is_dir() else 0)
        if want != mode:
            path.chmod(want)


def zonos_code(setup: ModuleType) -> None:
    spec = setup.CLONE_MODELS["zonos"]
    target = OUT / "zonos-code"
    target.mkdir()
    for name, sha256 in ZONOS_CODE.items():
        url = f"https://huggingface.co/{spec['repo']}/resolve/{spec['revision']}/{name}"
        with urllib.request.urlopen(url, timeout=120) as response:
            body = response.read()
        if hashlib.sha256(body).hexdigest() != sha256:
            raise SystemExit(f"{name} from {url} is not the file this script knows")
        (target / name).write_bytes(body)


def notices(prefix: Path, name: str) -> None:
    for dist, (version, info) in dists(site(prefix)).items():
        files = [
            p
            for p in info.rglob("*")
            if p.is_file() and re.match(r"(LICEN[CS]E|COPYING|NOTICE)", p.name, re.IGNORECASE)
        ]
        target = OUT / "NOTICES" / name / f"{dist}-{version}"
        target.mkdir(parents=True, exist_ok=True)
        meta = (info / "METADATA").read_text(encoding="utf-8", errors="replace")
        licence = re.findall(r"^(?:License(?:-Expression)?|Classifier: License ::.*): ?(.*)$", meta, re.MULTILINE)
        (target / "METADATA-licence.txt").write_text("\n".join(licence) + "\n", encoding="utf-8")
        for f in files:
            shutil.copy2(f, target / f.name)


def applio_source(setup: ModuleType) -> Path:
    target = OUT / "applio-src"
    shutil.copytree(setup.APPLIO_SOURCE, target, ignore=shutil.ignore_patterns("__pycache__"))
    # The web interface, live conversion and its own speech are not used; the GPU checker installs packages.
    for name in ("tabs", "realtime", "assets/themes", "docs", ".github", "rvc/lib/tools/gpu_checker.py"):
        path = target / name
        shutil.rmtree(path) if path.is_dir() else path.unlink(missing_ok=True)
    for tts in target.rglob("*tts*"):
        if tts.exists() and "rvc" not in tts.relative_to(target).parts[:1]:
            shutil.rmtree(tts) if tts.is_dir() else tts.unlink()
    return target


def main() -> None:
    setup = load_setup()
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)
    WORK.mkdir(parents=True, exist_ok=True)
    os.environ["MACOSX_DEPLOYMENT_TARGET"] = "14.0"
    home = str(Path.home())
    os.environ["RUSTFLAGS"] = f"--remap-path-prefix={home}=~"
    os.environ["CFLAGS"] = f"-ffile-prefix-map={home}=~"
    s = setup.Setup(root=ROOT, plat="macos", arch="arm64", data_dir=WORK / "data", gpu=setup.Gpu("mps"))
    envs = s._environments()
    cwd = WORK

    engine = new_prefix("engine", setup.ENGINE_PYTHON)
    install(engine, envs["engine"][2], cwd)
    for packages in (setup.ENGINE_NO_DEPS, setup.CONVERTER_NO_DEPS):  # two steps, as in setup.py
        install(engine, ["--no-deps", *packages, *setup.lock_args("engine")], cwd)
    for name in FROM_SOURCE:
        version = dists(site(engine))[name][0]
        # Not from uv's cache: a wheel built there earlier may name this machine's build folder.
        install(engine, ["--no-cache", "--reinstall-package", name, "--no-binary", name, f"{name}=={version}"], cwd)
    nltk = ", ".join(repr(name) for _kind, name in setup.NLTK_PACKAGES)
    run(
        python(engine),
        "-I",
        "-c",
        f"import nltk; [nltk.download(p, download_dir={str(engine / 'nltk_data')!r}) for p in ({nltk},)]",
    )

    for name in OVERLAYS:
        prefix = new_prefix(name, setup.ENGINE_PYTHON)
        install(prefix, envs[name][2], cwd)
        spec = setup.CLONE_MODELS.get(name, {})
        no_deps = setup.HOLOS_NO_DEPS if name == "holos" else spec.get("no_deps", ())
        if no_deps:
            install(prefix, ["--no-deps", *no_deps, *setup.lock_args(name)], cwd)
        if spec.get("after"):
            run(python(prefix), "-I", "-c", spec["after"], env={"PKUSEG_HOME": str(prefix / "pkuseg")})
        if name in STUB_NEEDS:
            install(prefix, STUB_NEEDS[name], cwd)
        keep_only_differences(prefix, engine)

    applio_src = applio_source(setup)
    applio = new_prefix("applio", setup.APPLIO_PYTHON)
    install(applio, envs["applio"][2], applio_src)

    for prefix in (engine, applio):
        shutil.copyfile(SITECUSTOMIZE, site(prefix) / "sitecustomize.py")
    for prefix in [engine, applio, *(OUT / n for n in OVERLAYS)]:
        scipy_with_its_own_blas(prefix, cwd)
        drop_unused(prefix, APPLIO_UNUSED if prefix == applio else frozenset())
        for stub, env in (("udtools", "holos"), ("pykakasi", "chatterbox")):
            if prefix.name == env:
                shutil.copytree(STUBS / stub, site(prefix) / stub)
        comply(prefix)
        relocate(prefix)
        notices(prefix, prefix.name)
    zonos_code(setup)
    # What zsvc_worker.py does: it finds chatterbox only in the engine's own environment.
    run(python(engine), "-I", "-c", "import importlib.util as u, sys; sys.exit(u.find_spec('chatterbox') is None)")
    open_to_readers(OUT)
    sizes = {p.name: run("du", "-sh", p).split()[0] for p in sorted(OUT.iterdir())}
    (OUT / "sizes.json").write_text(json.dumps(sizes, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(sizes, indent=2))


if __name__ == "__main__":
    main()
