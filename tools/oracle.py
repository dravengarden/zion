"""Differential oracle for the Rust port: answer JSON-lines cases with Python.

    python3 tools/oracle.py <matrix.pyz or src directory> < cases.jsonl > python.jsonl
    zion oracle < cases.jsonl > rust.jsonl

Both sides must answer every case identically (`tools/differential.py`).
"""

import json
import sys
from datetime import datetime, timedelta, timezone

sys.path.insert(0, sys.argv[1])

from matrix_memory.model import Refusal, canonical, digest, identity, redact, terms, timestamp  # noqa: E402
from matrix_memory.retrieval import analyze, normalize, rank  # noqa: E402
from matrix_memory.schema import json_value  # noqa: E402
from matrix_memory.store import normalized_span, quote_location  # noqa: E402


def refused(error):
    return {"error": error.code}


CORPUS = []


def answer(case):
    function, args = case.get("fn"), case.get("args", [])
    if function == "corpus":
        CORPUS[:] = args[0]
        return len(CORPUS)
    if function == "normalize_many":
        return [normalize(value) for value in args[0]]
    if function == "lower_many":
        return [value.lower() for value in args[0]]
    if function == "terms":
        return terms(args[0])
    if function == "analyze":
        return [[term, round(weight, 6)] for term, weight in sorted(analyze(args[0]).items())]
    if function == "redact":
        return redact(args[0])
    if function == "canonical":
        return canonical(args[0]).decode()
    if function == "json_value":
        try:
            json_value(args[0])
        except Refusal as error:
            return refused(error)
        return True
    if function == "digest":
        return digest(args[0])
    if function == "identity":
        try:
            identity(args[0])
            return True
        except Refusal:
            return False
    if function == "strip":
        return args[0].strip()
    if function == "splitlines":
        return args[0].splitlines()
    if function == "timestamp":
        try:
            moment = timestamp(args[0])
        except Refusal as error:
            return refused(error)
        return (moment - datetime(1970, 1, 1, tzinfo=timezone.utc)) // timedelta(microseconds=1)
    if function == "normalized_span":
        return normalized_span(args[0], args[1])
    if function == "quote_location":
        try:
            return quote_location(args[0], args[1])
        except Refusal as error:
            return refused(error)
    if function == "rank":
        records, binding, query, options = args
        records = CORPUS if records == "@corpus" else records
        try:
            ranked, notice, expansions = rank(
                records,
                binding,
                query,
                {},
                mode=options.get("mode", "auto"),
                selected=options.get("selected"),
                candidates=options.get("candidates", False),
                statistics={},
                protect=options.get("protect", "filter"),
                context=options.get("context", False),
            )
        except Refusal as error:
            return refused(error)
        return {
            "ranked": [
                [record["id"], round(score, 5), channels] for score, record, channels in ranked
            ],
            "notice": notice,
            "expansions": expansions,
        }
    return {"error": "unknown_function"}


for line in sys.stdin:
    print(canonical(answer(json.loads(line))).decode(), flush=False)
