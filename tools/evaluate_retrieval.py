"""Evaluate a frozen private corpus with an explicitly selected release binary.

python3 tools/evaluate_retrieval.py --corpus corpus.json --output report.json \
        --owner alice --runtime local --machine host-a [--provider codex] [--zion <binary>]
"""

import argparse
from collections import defaultdict
import hashlib
import json
import math
from pathlib import Path

from matrixkit import default_binary, oracle


def distribution(values):
    if not values:
        return {"samples": 0, "p50": None, "p95": None}
    ordered = sorted(values)
    return {
        "samples": len(ordered),
        "p50": ordered[math.ceil(len(ordered) * 0.5) - 1],
        "p95": ordered[math.ceil(len(ordered) * 0.95) - 1],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
    )
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--owner", required=True, help="owner of the frozen corpus")
    parser.add_argument(
        "--runtime", required=True, help="runtime identity for the evaluated binding"
    )
    parser.add_argument("--machine", required=True, help="execution-machine identity")
    parser.add_argument("--provider", default="codex", help="provider identity")
    args = parser.parse_args()

    raw = args.corpus.read_bytes()
    corpus = json.loads(raw)
    if not corpus["queries"]:
        parser.error("corpus must contain at least one labelled query")
    groups = defaultdict(lambda: {"cases": 0, "hit1": 0, "hit3": 0, "hit5": 0})
    # Records are keyed by id, in Store.records order.
    requests = [{"fn": "corpus", "args": [list(corpus["records"].values())]}]
    for case in corpus["queries"]:
        binding = dict(
            owner=args.owner,
            provider=args.provider,
            runtime=args.runtime,
            machine=args.machine,
            project=case["project"],
            session="retrieval-evaluation",
        )
        requests.append(
            {"fn": "search", "args": [binding, case["query"], 5, corpus["sequence"], 20]}
        )
    answers = oracle(args.zion or default_binary(), requests)[1:]
    timings = []
    cases = []
    for case, answer in zip(corpus["queries"], answers):
        if "error" in answer:
            raise SystemExit(f"search refused: {answer}")
        result = answer["result"]
        timings += answer["timingsMs"]
        ids = [record["id"] for record in result["results"]]
        rank = next(
            (index + 1 for index, identity in enumerate(ids) if identity in case["gold"]), None
        )
        group = groups[case["category"]]
        group["cases"] += 1
        for cutoff in (1, 3, 5):
            group["hit" + str(cutoff)] += rank is not None and rank <= cutoff
        cases.append(
            {
                "caseHash": hashlib.sha256(json.dumps(case, sort_keys=True).encode()).hexdigest(),
                "rank": rank,
            }
        )
    report = {
        "schema": "matrix.private-retrieval-probe/v1",
        "policy": result["policy"],
        "corpusSha256": hashlib.sha256(raw).hexdigest(),
        "sequence": corpus["sequence"],
        "cases": len(corpus["queries"]),
        "groups": dict(groups),
        "ranks": cases,
        "warmLatencyMs": distribution(timings),
        "notChecked": [
            "independent human relevance labels",
            "representative task quality",
            "native memory comparison",
            "semantic embeddings",
        ],
    }
    with args.output.open("x") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")
    print(json.dumps({key: value for key, value in report.items() if key != "ranks"}))


if __name__ == "__main__":
    main()
