#!/usr/bin/env python3
"""Summarize the app-wide missing-tools log (framework middle-layer spec, section 6.3).

Usage: missing-tools-summary.py [path/to/missing-tools.jsonl]
Default path: the per-user data folder (ASSEMBLY_DATA_DIR, else ~/Library/Application Support/Assembly Pro Engine).

Prints requests grouped by the actions used, with counts, then every proposed step type.
"""
import collections
import json
import os
import sys


def default_path():
    root = os.environ.get("ASSEMBLY_DATA_DIR") or os.path.expanduser("~/Library/Application Support/Assembly Pro Engine")
    return os.path.join(root, "missing-tools.jsonl")


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else default_path()
    groups = collections.defaultdict(list)
    proposals = []
    kinds = collections.Counter()
    bad = 0
    with open(path, encoding="utf-8") as f:
        for line in f:
            try:
                row = json.loads(line)
            except ValueError:
                bad += 1
                continue
            kinds[row.get("kind")] += 1
            actions = row.get("actions") or {}
            key = ", ".join(f"{a} x{n}" for a, n in sorted(actions.items())) or f"({row.get('kind')})"
            groups[key].append(row)
            if row.get("proposed_step_type"):
                proposals.append(row)
    print(f"{path}: " + ", ".join(f"{k} {n}" for k, n in sorted(kinds.items(), key=str)) + (f", unreadable {bad}" if bad else ""))
    print("\nRequests by actions used:")
    for key, rows in sorted(groups.items(), key=lambda kv: -len(kv[1])):
        print(f"\n  {len(rows):4d}  {key}")
        for row in rows[:5]:
            print(f"        - [{row.get('project')}] {row.get('request') or row.get('instruction') or ''}"[:160])
        if len(rows) > 5:
            print(f"        ... {len(rows) - 5} more")
    print(f"\nProposed step types: {len(proposals)}")
    for row in proposals:
        step = row["proposed_step_type"]
        name = step.get("name") if isinstance(step, dict) else step
        print(f"  - {name}: {row.get('request')}"[:160])


if __name__ == "__main__":
    main()
