"""Run the same fail-fast gates locally and in CI."""

import argparse
from contextlib import nullcontext
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLCHAIN = ["+stable-x86_64-pc-windows-msvc"] if sys.platform == "win32" else ["+stable"]


def checks(separate_gpu_job: bool):
    cargo = ["cargo", *TOOLCHAIN]
    yield (sys.executable, "-m", "unittest", "discover", "-s", "scripts", "-p", "test_wait_for_window.py")
    yield (sys.executable, "scripts/check_manifests.py")
    for target in ("wasm32-unknown-unknown", "thumbv7em-none-eabi"):
        yield (*cargo, "check", "--locked", "-p", "irui-core", "-p", "irui-backend-web",
            "-p", "irui-backend-baremetal", "--no-default-features", "--target", target)
    yield (*cargo, "test", "--locked", "--workspace")
    yield (*cargo, "test", "--locked", "-p", "irui", "--example", "data_grid", "--example", "panels",
        "--example", "gallery", "--example", "widgets", "--example", "todo", "--example", "saved_note")
    for feature in ("window", "shaped-text", "grapheme"):
        yield (*cargo, "test", "--locked", "-p", "irui", "--features", feature)
    # GPU-less renderer tests (WGSL validation, instancing): GPU-dependent
    # tests skip themselves unless IRUI_REQUIRE_GPU is set (separate job).
    yield (*cargo, "test", "--locked", "-p", "irui-backend-gpu", "--features", "renderer,shaped-text")
    all_features = ["--workspace", "--all-features"]
    if separate_gpu_job:
        all_features.extend(["--exclude", "irui-backend-gpu"])
    yield (*cargo, "test", "--locked", *all_features)
    yield (*cargo, "clippy", "--locked", "--workspace", "--all-targets", "--all-features",
        "--", "-D", "warnings")
    yield (*cargo, "fmt", "--all", "--", "--check")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--separate-gpu-job", action="store_true",
                        help="Run the all-feature GPU crate suite in a separate required job.")
    parser.add_argument("--json-report", type=Path, metavar="PATH",
                        help="Write command results as JSON to a new file, even on failure.")
    args = parser.parse_args()
    report = {
        "schema_version": 1,
        "separate_gpu_job": args.separate_gpu_job,
        "gpu_required": "IRUI_REQUIRE_GPU" in os.environ,
        "checks": [
            {"argv": argv, "status": "not_run", "exit_code": None}
            for argv in checks(args.separate_gpu_job)
        ],
    }
    output = args.json_report.open("x", encoding="utf-8") if args.json_report else nullcontext()
    with output as stream:
        try:
            for check in report["checks"]:
                argv = check["argv"]
                print(" ".join(argv), flush=True)
                try:
                    code = subprocess.run(argv, cwd=ROOT).returncode
                except OSError as error:
                    check.update(status="failed", error=str(error))
                    raise
                except KeyboardInterrupt:
                    check.update(status="interrupted")
                    raise
                check.update(status="failed" if code else "passed", exit_code=code)
                if code:
                    raise SystemExit(code)
        finally:
            if stream is not None:
                json.dump(report, stream, indent=2)
                stream.write("\n")


if __name__ == "__main__":
    main()
