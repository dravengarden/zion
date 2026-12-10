"""Paired extraction replay on frozen production observations.

    python3 tools/replay_extraction.py --zion <binary> \\
        --instance-json <the instance's instance.json> --journal <dir> \\
        --observations <dir> [--observations <dir>] --jobs <dir> [--jobs <dir>] \\
        --from 2024-05-01T06:00:00Z --to 2024-05-01T09:00:00Z \\
        --owner alice --runtime local --out <new-dir> [--project example] [--limit N] [--dry-run]

Rebuilds a disposable instance as the store was at the last journal sequence
committed before --from, then replays the window's observations through
`observe` in production order. Each production batch (a lead job and its
members) is observed together and extracted by one `reflect`, so both arms of
a comparison see the same batches.

The driver is the instance's own extractor argv with its Matrix binary
replaced by --zion, so the arm under test is that binary's extraction
policy while the model, reasoning effort and the native CLI's owned
authentication environment stay exactly the instance's. Credentials are never
read or copied here. `--executable` with `--model` instead compares models:
the driver's native turn is that executable, under the same release and
prompt. Supply the original owner and runtime identities so the replay does
not silently relabel history. Nothing writes the source instance; the
disposable instance, its jobs and a summary are written under a fresh --out
directory, one run per arm. Keep these private artifacts out of product Git.
"""

import argparse
from datetime import datetime
import json
from pathlib import Path
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from matrixkit import Instance  # noqa: E402

IDLE_SECONDS = 1
SETTLE_SECONDS = 1.6
PROVIDERS = ("claude", "codex")


def instant(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def load_directory(directories):
    found = {}
    for directory in directories:
        for path in sorted(Path(directory).glob("*.json")):
            if path.name in found:
                continue
            try:
                found[path.name] = json.loads(path.read_text())
            except ValueError:
                continue
    return list(found.values())


def sequence_before(journal, moment):
    """The last journal sequence whose records were all committed before `moment`."""
    sequence = 0
    for path in Path(journal).glob("*.json"):
        number = int(path.name.split("-", 1)[0])
        entry = json.loads(path.read_text())
        records = entry.get("records") or [entry.get("record") or {}]
        times = [r.get("updated_at") or r.get("created_at") for r in records if isinstance(r, dict)]
        times = [t for t in times if t]
        if times and instant(max(times)) < moment:
            sequence = max(sequence, number)
    return sequence


def plan(observations, jobs, start, end, project):
    """The production batches whose lead turn falls in the window.

    One batch is one unit: its lead and every member it was extracted with,
    including members observed just before the window, so the replayed job
    sees the evidence production saw. Observations that production turned
    into no learning job are left out; they would add jobs production never
    ran, and extraction reads only an observation's own events.
    """
    known = {observation["id"]: observation for observation in observations}
    skipped = {"provider": 0, "project": 0, "no_job": 0, "missing_member": 0}
    leads = []
    for identifier, observation in known.items():
        at = instant(observation["observed_at"])
        if not (start <= at < end):
            continue
        binding = observation.get("binding", {})
        if binding.get("provider") not in PROVIDERS:
            skipped["provider"] += 1
            continue
        if project and binding.get("project") != project:
            skipped["project"] += 1
            continue
        leads.append(identifier)
    by_id = {job["id"]: job for job in jobs}
    groups, window = [], {}
    for identifier in sorted(leads, key=lambda i: known[i]["observed_at"]):
        job = by_id.get(identifier)
        if job is None or "lead" in job:
            skipped["no_job"] += 1
            continue
        members = [identifier]
        for member in job.get("members", []):
            if member in known:
                members.append(member)
            else:
                skipped["missing_member"] += 1
        groups.append({"lead": identifier, "members": members})
        for member in members:
            window[member] = known[member]
    groups.sort(key=lambda g: by_id[g["lead"]].get("created_at", ""))
    return window, groups, skipped


def arm_driver(extractor, matrix):
    """The instance's extractor argv with its Matrix binary replaced.

    Keeps the model, reasoning effort and the native CLI's owned environment
    (including HOME) exactly as configured, so one arm differs only by the
    Matrix release whose extraction policy and prompt are under test.
    """
    if not isinstance(extractor, list) or "infer-codex" not in extractor:
        raise SystemExit("instance.json needs an infer-codex extractor argv")
    argv = list(extractor)
    argv[argv.index("infer-codex") - 1] = str(matrix.resolve())
    return argv


def model_arm(matrix, executable, model):
    """A driver whose native turn is `executable` answering as `model`.

    For a model comparison rather than a release comparison: the instance's
    native CLI, its environment and its reasoning effort are dropped, and
    `executable` owns authentication.
    """
    return [
        str(matrix.resolve()),
        "infer-codex",
        "--executable",
        str(Path(executable).resolve()),
        "--model",
        model,
    ]


def observe(instance, observation):
    binding = observation["binding"]
    wire = {key: binding[key] for key in ("project", "machine", "session") if key in binding}
    return instance.call(
        "observe",
        {"turn": observation["turn"], "events": observation["events"]},
        wire,
        binding["provider"],
    )


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--zion", "--matrix", type=Path, required=True, help="release binary of this arm"
    )
    parser.add_argument("--instance-json", type=Path, required=True)
    parser.add_argument("--journal", type=Path, required=True)
    parser.add_argument("--observations", type=Path, action="append", required=True)
    parser.add_argument("--jobs", type=Path, action="append", required=True)
    parser.add_argument("--from", dest="start", required=True)
    parser.add_argument("--to", dest="end", required=True)
    parser.add_argument("--owner", required=True, help="owner of the source observations")
    parser.add_argument("--runtime", required=True, help="runtime of the source observations")
    parser.add_argument("--project", help="replay only this project's observations")
    parser.add_argument("--limit", type=int, help="replay at most this many production batches")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--dry-run", action="store_true", help="print the plan without inference")
    parser.add_argument(
        "--executable",
        type=Path,
        help="replace the native CLI for a model comparison (needs --model)",
    )
    parser.add_argument("--model", help="the model the replacement executable answers as")
    args = parser.parse_args()
    start, end = instant(args.start), instant(args.end)
    # A bare relative name would otherwise be looked up on PATH by subprocess.
    args.zion = args.zion.resolve()
    settings = json.loads(args.instance_json.read_text())
    if bool(args.executable) != bool(args.model):
        raise SystemExit("--executable and --model go together")
    if args.executable:
        driver = model_arm(args.zion, args.executable, args.model)
    else:
        driver = arm_driver(settings.get("extractor"), args.zion)
    observations = load_directory(args.observations)
    jobs = load_directory(args.jobs)
    window, groups, skipped = plan(observations, jobs, start, end, args.project)
    if args.limit:
        groups = groups[: args.limit]
    for group in groups:
        for member in group["members"]:
            binding = window[member]["binding"]
            if binding.get("owner") != args.owner or binding.get("runtime") != args.runtime:
                parser.error("selected batch does not match --owner and --runtime")
    sequence = sequence_before(args.journal, start)
    summary = {
        "arm": {"matrix": str(args.zion), "driver": driver},
        "window": {"from": args.start, "to": args.end, "project": args.project},
        "journal_sequence": sequence,
        "observations": len(window),
        "skipped": skipped,
        "groups": [{"lead": g["lead"], "members": g["members"]} for g in groups],
    }
    print(
        json.dumps({k: v for k, v in summary.items() if k != "groups"} | {"groups": len(groups)}),
        flush=True,
    )
    if args.dry_run:
        return
    args.out.mkdir(parents=True, mode=0o700, exist_ok=False)
    with Instance(args.zion, args.owner, settings["projects"], prefix="matrix-replay-") as instance:
        # The temporary enrollment, not the original access file, fixes the
        # authenticated runtime. This also works with releases predating the
        # configurable init runtime.
        access_path = instance.private / "access.json"
        access = json.loads(access_path.read_text())
        for client in access["clients"]:
            client["runtime"] = args.runtime
        access_path.write_text(json.dumps(access, sort_keys=True, separators=(",", ":")) + "\n")
        journal = instance.root / "journal"
        if any(journal.iterdir()):
            raise SystemExit("init wrote journal entries; cannot overlay the production journal")
        copied = 0
        for path in sorted(Path(args.journal).glob("*.json")):
            if int(path.name.split("-", 1)[0]) <= sequence:
                shutil.copy2(path, journal / path.name)
                copied += 1
        summary["journal_entries"] = copied
        current = json.loads((instance.root / "instance.json").read_text())
        for key in ("extraction_max_wait_seconds", "raw_retention_days", "storage_schema"):
            if key in settings:
                current[key] = settings[key]
        current.update(
            extractor=driver,
            extraction_idle_seconds=IDLE_SECONDS,
            consolidation_interval_seconds=0,
            push=False,
        )
        current.pop("evaluation_archive", None)
        (instance.root / "instance.json").write_text(
            json.dumps(current, sort_keys=True, separators=(",", ":")) + "\n"
        )
        instance.serve()
        status = instance.cli("status", "--instance", str(instance.root))
        summary["store_before"] = status.get("memories")
        print(
            json.dumps(
                {"store_before": status.get("memories"), "sequence": status.get("sequence")}
            ),
            flush=True,
        )
        results = []
        for index, group in enumerate(groups):
            for member in sorted(group["members"], key=lambda i: window[i]["observed_at"]):
                observe(instance, window[member])
            time.sleep(SETTLE_SECONDS)
            started = time.monotonic()
            outcome = instance.cli("reflect", "--instance", str(instance.root))
            elapsed = round(time.monotonic() - started, 1)
            fresh = []
            for path in (instance.private / "jobs").glob("*.json"):
                job = json.loads(path.read_text())
                if (
                    job.get("state") in ("completed", "rejected")
                    and job.get("completed_at")
                    and not any(r["job"] == job["id"] for r in results)
                ):
                    fresh.append(job)
            for job in fresh:
                if "lead" in job:
                    continue
                results.append(
                    {
                        "group": index,
                        "job": job["id"],
                        "state": job.get("state"),
                        "error": job.get("error"),
                        "members": len(job.get("members", [])),
                        "entries": job.get("entries", []),
                        "receipts": job.get("receipts", []),
                        "memories": (job.get("result") or {}).get("memories"),
                        "usage": (job.get("result") or {}).get("_usage"),
                        "elapsed": elapsed,
                    }
                )
            print(
                json.dumps(
                    {
                        "group": index,
                        "of": len(groups),
                        "members": len(group["members"]),
                        "reflect": outcome,
                        "elapsed": elapsed,
                        "jobs": [
                            (r["state"], len(r["receipts"])) for r in results if r["group"] == index
                        ],
                    }
                ),
                flush=True,
            )
        summary["results"] = results
        summary["store_after"] = instance.cli("status", "--instance", str(instance.root)).get(
            "memories"
        )
        instance.stop()
        target = args.out / "instance"
        shutil.copytree(
            instance.root,
            target,
            ignore=shutil.ignore_patterns(
                "access.json",
                "*.lock",
                "runtime.json",
                "claude.json",
                "codex.json",
                "operator.json",
                "*enrollment*",
            ),
        )
    with (args.out / "summary.json").open("x") as stream:
        stream.write(json.dumps(summary, ensure_ascii=False, indent=1) + "\n")
    print(
        json.dumps(
            {"done": True, "jobs": len(summary["results"]), "store_after": summary["store_after"]}
        ),
        flush=True,
    )


if __name__ == "__main__":
    main()
